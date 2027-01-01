//! App-side access to a guest bridge's `/windows` v2 feed.
//!
//! The bridge owns the merged snapshot state; this module wraps its feed
//! in a cloneable per-session handle plus pure helpers for liveness and
//! change detection so engine and CLI consumers share one typed view.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "app-side /windows feed consumer API used by the stream engine integration"
    )
)]

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use reims_guest_bridge::{WindowsFeed, WindowsFeedView};
use reims_stream::types::{WindowEvent, WindowSnapshot};

/// Freshness verdict for a `/windows` feed at one host clock instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsLiveness {
    /// No message has been accepted yet (wingeom or agent not reporting).
    Waiting,
    /// The last accepted message is at most
    /// [`reims_guest_bridge::WINDOWS_STALE_AFTER_MS`] old.
    Fresh,
    /// The last accepted message is older than
    /// [`reims_guest_bridge::WINDOWS_STALE_AFTER_MS`].
    Stale,
}

/// Current host wall-clock time in Unix milliseconds.
pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Classifies a feed view at `now_unix_ms`.
pub(crate) fn windows_liveness(view: &WindowsFeedView, now_unix_ms: u64) -> WindowsLiveness {
    if view.last_rx_unix_ms == 0 {
        WindowsLiveness::Waiting
    } else if view.is_fresh(now_unix_ms) {
        WindowsLiveness::Fresh
    } else {
        WindowsLiveness::Stale
    }
}

/// Cloneable typed handle to one in-process bridge's `/windows` feed.
#[derive(Clone)]
pub(crate) struct BridgeWindowsFeed {
    feed: WindowsFeed,
}

impl Default for BridgeWindowsFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeWindowsFeed {
    /// Creates a standalone feed, attached to a bridge config by the caller.
    pub(crate) fn new() -> Self {
        Self {
            feed: WindowsFeed::new(),
        }
    }

    /// Wraps an existing bridge feed handle.
    pub(crate) fn from_feed(feed: WindowsFeed) -> Self {
        Self { feed }
    }

    /// Returns the underlying bridge feed handle for attachment to a
    /// [`reims_guest_bridge::BridgeConfig`].
    pub(crate) fn handle(&self) -> WindowsFeed {
        self.feed.clone()
    }

    /// Subscribes to the latest-wins watch channel of feed views.
    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<WindowsFeedView> {
        self.feed.subscribe()
    }

    /// Returns the current feed view without subscribing.
    pub(crate) fn view(&self) -> WindowsFeedView {
        self.feed.view()
    }

    /// Returns the latest merged guest window snapshot, if reported.
    pub(crate) fn latest(&self) -> Option<Arc<WindowSnapshot>> {
        self.feed.latest()
    }

    /// Freshness verdict at `now_unix_ms`.
    pub(crate) fn liveness(&self, now_unix_ms: u64) -> WindowsLiveness {
        windows_liveness(&self.view(), now_unix_ms)
    }

    /// Whether the last accepted message is at most 3 s old.
    pub(crate) fn is_fresh(&self, now_unix_ms: u64) -> bool {
        self.feed.is_fresh(now_unix_ms)
    }

    /// Whether the feed is stale (including before the first message).
    pub(crate) fn is_stale(&self, now_unix_ms: u64) -> bool {
        self.feed.is_stale(now_unix_ms)
    }

    /// Age of the last accepted message at `now_unix_ms`, or `None` before
    /// any message was accepted.
    pub(crate) fn age_ms(&self, now_unix_ms: u64) -> Option<u64> {
        self.view().age_ms(now_unix_ms)
    }

    /// Full `GET /windows` JSON response at `now_unix_ms`, if a snapshot
    /// has been accepted.
    pub(crate) fn http_snapshot(&self, now_unix_ms: u64) -> Option<serde_json::Value> {
        self.feed.http_snapshot(now_unix_ms)
    }

    /// Starts a change cursor for consumers that poll instead of awaiting
    /// the watch channel.
    pub(crate) fn cursor(&self) -> WindowsFeedCursor {
        WindowsFeedCursor::default()
    }
}

/// What changed in the feed since a cursor's previous poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsFeedChanges {
    /// Whether the merged snapshot differs from the one last reported.
    pub(crate) snapshot_changed: bool,
    /// Current merged snapshot, if any.
    pub(crate) snapshot: Option<Arc<WindowSnapshot>>,
    /// New NSWorkspace event that arrived since the previous poll.
    pub(crate) event: Option<WindowEvent>,
    /// Feed revision observed by this poll.
    pub(crate) revision: u64,
}

/// Consumer-side cursor that reports only new snapshots and events.
#[derive(Debug, Clone, Default)]
pub(crate) struct WindowsFeedCursor {
    snapshot: Option<Arc<WindowSnapshot>>,
    event_revision: u64,
}

impl WindowsFeedCursor {
    /// Returns the changes since the previous poll, or `None` when neither
    /// a snapshot nor an event changed (heartbeats alone do not signal).
    pub(crate) fn poll(&mut self, view: &WindowsFeedView) -> Option<WindowsFeedChanges> {
        let snapshot_changed = match (&view.snapshot, &self.snapshot) {
            (None, None) => false,
            (Some(new), Some(old)) => !Arc::ptr_eq(new, old) || new.seq != old.seq,
            _ => true,
        };
        let event = view
            .last_event
            .as_ref()
            .filter(|_| view.last_event_revision > self.event_revision)
            .cloned();
        if !snapshot_changed && event.is_none() {
            return None;
        }
        self.snapshot = view.snapshot.clone();
        self.event_revision = self.event_revision.max(view.last_event_revision);
        Some(WindowsFeedChanges {
            snapshot_changed,
            snapshot: view.snapshot.clone(),
            event,
            revision: view.revision,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{BridgeWindowsFeed, WindowsFeedCursor, WindowsLiveness, now_unix_ms};
    use reims_guest_bridge::{WindowsApply, WindowsFeed};
    use reims_stream::types::WindowEvent;

    const FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../stream/tests/fixtures/wingeom.ndjson"
    ));

    fn fixture_lines() -> Vec<&'static str> {
        FIXTURE
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect()
    }

    #[test]
    fn liveness_waits_then_turns_stale_after_three_seconds() {
        let feed = BridgeWindowsFeed::new();
        assert_eq!(feed.liveness(1_000), WindowsLiveness::Waiting);
        assert!(feed.is_stale(1_000));
        let lines = fixture_lines();
        assert_eq!(
            feed.handle().apply_json(lines[1].as_bytes(), 10_000),
            WindowsApply::Accepted,
            "snap accepted"
        );
        assert_eq!(feed.liveness(10_000), WindowsLiveness::Fresh);
        assert!(feed.is_fresh(10_000 + 3_000));
        assert_eq!(
            feed.liveness(10_000 + 3_000),
            WindowsLiveness::Fresh,
            "exactly 3 s is still fresh"
        );
        assert_eq!(feed.liveness(10_000 + 3_001), WindowsLiveness::Stale);
        assert!(feed.is_stale(10_000 + 3_001));
        assert_eq!(feed.age_ms(10_000 + 3_001), Some(3_001));
        assert_eq!(
            feed.handle().apply_json(lines[3].as_bytes(), 20_000),
            WindowsApply::Accepted
        );
        assert_eq!(feed.liveness(20_000), WindowsLiveness::Fresh);
    }

    #[test]
    fn cursor_reports_snapshot_and_event_changes_only_when_new() {
        let lines = fixture_lines();
        let feed = BridgeWindowsFeed::new();
        let mut cursor: WindowsFeedCursor = feed.cursor();
        assert_eq!(cursor.poll(&feed.view()), None, "empty feed has no changes");
        assert_eq!(
            feed.handle().apply_json(lines[1].as_bytes(), 50_000),
            WindowsApply::Accepted
        );
        let first = cursor.poll(&feed.view()).expect("snap is a change");
        assert!(first.snapshot_changed);
        assert_eq!(
            first.snapshot.as_ref().map(|snapshot| snapshot.seq),
            Some(1)
        );
        assert_eq!(first.event, None);
        assert_eq!(cursor.poll(&feed.view()), None, "same view is unchanged");

        for (index, line) in lines.iter().enumerate().take(13).skip(2) {
            let now = 50_100 + index as u64;
            assert_eq!(
                feed.handle().apply_json(line.as_bytes(), now),
                WindowsApply::Accepted,
                "line {}",
                index + 1
            );
        }
        let mid = cursor.poll(&feed.view()).expect("delta and event");
        assert!(mid.snapshot_changed);
        assert_eq!(mid.snapshot.as_ref().map(|snapshot| snapshot.seq), Some(10));
        assert_eq!(
            mid.event,
            Some(WindowEvent::Space {
                space_id: 123_456_789
            })
        );
        assert_eq!(mid.revision, 12);
        assert_eq!(cursor.poll(&feed.view()), None);

        for (index, line) in lines.iter().enumerate().skip(13) {
            let now = 51_000 + index as u64;
            assert_eq!(
                feed.handle().apply_json(line.as_bytes(), now),
                WindowsApply::Accepted
            );
        }
        let end = cursor.poll(&feed.view()).expect("keyframe snapshot");
        assert!(end.snapshot_changed);
        assert_eq!(end.snapshot.as_ref().map(|snapshot| snapshot.seq), Some(15));
        assert_eq!(end.event, None, "no new event since the Space event");
        assert_eq!(end.revision, 15);
        assert_eq!(cursor.poll(&feed.view()), None);
    }

    #[test]
    fn cursor_reports_an_event_without_a_snapshot_change() {
        let lines = fixture_lines();
        let feed = BridgeWindowsFeed::new();
        let mut cursor = feed.cursor();
        assert_eq!(
            feed.handle().apply_json(lines[1].as_bytes(), 70_000),
            WindowsApply::Accepted
        );
        assert!(cursor.poll(&feed.view()).is_some());
        assert_eq!(
            feed.handle().apply_json(lines[4].as_bytes(), 70_100),
            WindowsApply::Accepted
        );
        let changes = cursor.poll(&feed.view()).expect("event change");
        assert!(!changes.snapshot_changed);
        assert_eq!(
            changes.event,
            Some(WindowEvent::Activate {
                pid: 412,
                bundle: String::from("com.apple.Safari"),
                app: String::from("Safari"),
            })
        );
        assert_eq!(changes.revision, 2);
        assert_eq!(cursor.poll(&feed.view()), None);
    }

    #[test]
    fn subscribe_receives_the_latest_view_and_shared_handles_stay_equal() {
        let raw = WindowsFeed::new();
        let wrapped = BridgeWindowsFeed::from_feed(raw.clone());
        assert_eq!(raw, wrapped.handle());
        let mut receiver = wrapped.subscribe();
        assert_eq!(receiver.borrow_and_update().revision, 0);
        let lines = fixture_lines();
        assert_eq!(
            wrapped.handle().apply_json(lines[1].as_bytes(), 5_000),
            WindowsApply::Accepted
        );
        assert!(receiver.has_changed().expect("watch stays open"));
        let view = receiver.borrow_and_update().clone();
        assert_eq!(view.revision, 1);
        assert_eq!(
            view.snapshot
                .as_ref()
                .map(|snapshot| snapshot.inst.as_str()),
            Some("3fa9c2d1")
        );
        assert_eq!(wrapped.latest().map(|snapshot| snapshot.seq), Some(1));
        assert_eq!(raw.latest().map(|snapshot| snapshot.seq), Some(1));
        assert!(wrapped.is_fresh(5_100));
        assert!(!wrapped.is_stale(5_100));
        assert_eq!(wrapped.age_ms(5_100), Some(100));
        assert!(wrapped.is_stale(5_000 + 3_001));
        assert!(!wrapped.is_fresh(5_000 + 3_001));
        let value = wrapped.http_snapshot(5_100).expect("http snapshot");
        assert_eq!(value["windows"].as_array().map(Vec::len), Some(7));
        let default = BridgeWindowsFeed::default();
        assert_eq!(default.liveness(1), WindowsLiveness::Waiting);
    }

    #[test]
    fn session_accessors_expose_the_attached_feed() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        assert!(crate::bridge::sessions::active_windows_feed(&studio).is_none());
        let wrapper = BridgeWindowsFeed::new();
        let lines = fixture_lines();
        assert_eq!(
            wrapper.handle().apply_json(lines[1].as_bytes(), 1_000),
            WindowsApply::Accepted
        );
        let (stop, _stopped) = tokio::sync::oneshot::channel();
        studio.bridge.vms.insert(
            studio.vm.name.clone(),
            crate::state::VmBridgeSession {
                session: studio.bridge.session.clone(),
                stop: std::sync::Arc::new(std::sync::Mutex::new(Some(stop))),
                healthy: true,
                health_failures: 0,
                health_pending: false,
                served_port: None,
                served_token: None,
                install_secret: None,
                guest_tools_handle: None,
                clipboard_policy_handle: None,
                dns_policy_handle: None,
                windows_feed: Some(wrapper.clone()),
                menubar_feed: None,
                apps_jobs: None,
                drag_in: None,
            },
        );
        let exposed =
            crate::bridge::sessions::active_windows_feed(&studio).expect("active bridge feed");
        assert_eq!(exposed.latest().map(|snapshot| snapshot.seq), Some(1));
        assert!(crate::bridge::sessions::windows_feed(&studio, &studio.vm.name).is_some());
        assert!(crate::bridge::sessions::windows_feed(&studio, "missing-vm").is_none());
    }

    #[test]
    fn http_snapshot_exposes_merge_metadata_and_clock_helpers() {
        let feed = BridgeWindowsFeed::new();
        let lines = fixture_lines();
        assert_eq!(feed.http_snapshot(1_000), None);
        assert_eq!(
            feed.handle().apply_json(lines[1].as_bytes(), 80_000),
            WindowsApply::Accepted
        );
        let value = feed.http_snapshot(80_250).expect("http snapshot");
        assert_eq!(value["v"], 2);
        assert_eq!(value["seq"], 1);
        assert_eq!(value["t"], 1_767_225_600_012_u64);
        assert_eq!(value["sr"], false);
        assert_eq!(value["stale"], false);
        assert_eq!(value["age_ms"], 250);
        assert_eq!(value["revision"], 1);
        assert_eq!(value["windows"].as_array().map(Vec::len), Some(7));
        assert!(now_unix_ms() > 0);
    }
}
