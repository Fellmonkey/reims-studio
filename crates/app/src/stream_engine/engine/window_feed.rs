//! Guest window snapshot input for the engine main loop.
//!
//! The engine polls a [`WindowSource`] on every wake-up instead of coupling
//! its loop to UI ticks or a tokio runtime. Lifecycle code can either wrap
//! the in-process bridge feed with [`BridgeWindowSource`] or forward updates
//! over the channel pair from [`window_feed_channel`].

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use reims_stream::types::{WindowEvent, WindowSnapshot};

use crate::bridge::windows::BridgeWindowsFeed;

/// One change observed from the guest window feed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowUpdate {
    /// Feed revision observed with this update (monotonic, informational).
    pub revision: u64,
    /// Latest merged snapshot when [`Self::snapshot_changed`] is `true`.
    pub snapshot: Option<Arc<WindowSnapshot>>,
    /// Whether [`Self::snapshot`] differs from the previously observed one.
    pub snapshot_changed: bool,
    /// A new workspace event, when one arrived since the previous poll.
    pub event: Option<WindowEvent>,
}

/// Pull source of guest window feed updates polled by the engine loop.
pub trait WindowSource: Send {
    /// Returns the latest change since the previous call, or `None`.
    fn poll(&mut self) -> Option<WindowUpdate>;
}

/// Sender side of the channel window feed for lifecycle code and tests.
#[derive(Debug, Clone)]
pub struct WindowFeedSender {
    tx: Sender<WindowUpdate>,
}

impl WindowFeedSender {
    /// Sends one update; returns `false` when the engine has stopped polling.
    pub fn send(&self, update: WindowUpdate) -> bool {
        self.tx.send(update).is_ok()
    }

    /// Sends a changed snapshot (with `snapshot_changed = true`).
    pub fn send_snapshot(&self, snapshot: WindowSnapshot) -> bool {
        self.send(WindowUpdate {
            revision: snapshot.seq,
            snapshot: Some(Arc::new(snapshot)),
            snapshot_changed: true,
            event: None,
        })
    }

    /// Sends a workspace event without a snapshot change.
    pub fn send_event(&self, event: WindowEvent) -> bool {
        self.send(WindowUpdate {
            revision: 0,
            snapshot: None,
            snapshot_changed: false,
            event: Some(event),
        })
    }
}

/// Receiver side of the channel window feed.
pub struct ChannelWindowSource {
    rx: Receiver<WindowUpdate>,
}

impl WindowSource for ChannelWindowSource {
    fn poll(&mut self) -> Option<WindowUpdate> {
        let mut merged: Option<WindowUpdate> = None;
        for update in self.rx.try_iter() {
            let entry = merged.get_or_insert_with(WindowUpdate::default);
            entry.revision = entry.revision.max(update.revision);
            if update.snapshot_changed && update.snapshot.is_some() {
                entry.snapshot = update.snapshot;
                entry.snapshot_changed = true;
            }
            if update.event.is_some() {
                entry.event = update.event;
            }
        }
        merged
    }
}

/// Creates a channel-backed window feed for lifecycle code and tests.
#[must_use]
pub fn window_feed_channel() -> (WindowFeedSender, ChannelWindowSource) {
    let (tx, rx) = mpsc::channel();
    (WindowFeedSender { tx }, ChannelWindowSource { rx })
}

/// Polls the in-process bridge `/windows` feed for snapshot and workspace
/// event changes (including heartbeat-only freshness updates).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wrapped by the Stream lifecycle integration")
)]
pub(crate) struct BridgeWindowSource {
    feed: BridgeWindowsFeed,
    cursor: crate::bridge::windows::WindowsFeedCursor,
    last_revision: u64,
    last_rx_unix_ms: u64,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wrapped by the Stream lifecycle integration")
)]
impl BridgeWindowSource {
    /// Wraps an existing bridge feed handle.
    pub(crate) fn from_feed(feed: BridgeWindowsFeed) -> Self {
        let view = feed.view();
        Self {
            cursor: feed.cursor(),
            feed,
            last_revision: view.revision,
            last_rx_unix_ms: view.last_rx_unix_ms,
        }
    }
}

impl WindowSource for BridgeWindowSource {
    fn poll(&mut self) -> Option<WindowUpdate> {
        let view = self.feed.view();
        let changed_revision = view.revision != self.last_revision;
        let changed_rx = view.last_rx_unix_ms != self.last_rx_unix_ms;
        if !changed_revision && !changed_rx {
            return None;
        }
        self.last_revision = view.revision;
        self.last_rx_unix_ms = view.last_rx_unix_ms;
        match self.cursor.poll(&view) {
            Some(changes) => Some(WindowUpdate {
                revision: changes.revision,
                snapshot: changes
                    .snapshot_changed
                    .then_some(changes.snapshot)
                    .flatten(),
                snapshot_changed: changes.snapshot_changed,
                event: changes.event,
            }),
            None => Some(WindowUpdate {
                revision: view.revision,
                snapshot: None,
                snapshot_changed: false,
                event: None,
            }),
        }
    }
}
