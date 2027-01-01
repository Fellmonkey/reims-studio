//! App-side access to a guest bridge's `/menubar` v1 AX menu bar feed.
//!
//! The bridge owns the latest snapshot state; this module wraps its feed in
//! a cloneable per-session handle plus liveness helpers so the upcoming
//! native menu bar presentation and diagnostics share one typed view.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "app-side /menubar feed consumer API used by the upcoming native menu bar presentation"
    )
)]

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use reims_guest_bridge::{MenubarFeed, MenubarFeedView};
use reims_stream::types::MenuBarSnapshot;

/// Freshness verdict for a `/menubar` feed at one host clock instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenubarLiveness {
    /// No snapshot has been accepted yet (helper or agent not reporting).
    Waiting,
    /// The last accepted snapshot is at most
    /// [`reims_guest_bridge::MENUBAR_STALE_AFTER_MS`] old.
    Fresh,
    /// The last accepted snapshot is older than
    /// [`reims_guest_bridge::MENUBAR_STALE_AFTER_MS`].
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
pub(crate) fn menubar_liveness(view: &MenubarFeedView, now_unix_ms: u64) -> MenubarLiveness {
    if view.last_rx_unix_ms == 0 {
        MenubarLiveness::Waiting
    } else if view.is_fresh(now_unix_ms) {
        MenubarLiveness::Fresh
    } else {
        MenubarLiveness::Stale
    }
}

/// Cloneable typed handle to one in-process bridge's `/menubar` feed.
#[derive(Clone)]
pub(crate) struct BridgeMenubarFeed {
    feed: MenubarFeed,
}

impl Default for BridgeMenubarFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeMenubarFeed {
    /// Creates a standalone feed, attached to a bridge config by the caller.
    pub(crate) fn new() -> Self {
        Self {
            feed: MenubarFeed::new(),
        }
    }

    /// Wraps an existing bridge feed handle.
    pub(crate) fn from_feed(feed: MenubarFeed) -> Self {
        Self { feed }
    }

    /// Returns the underlying bridge feed handle for attachment to a
    /// [`reims_guest_bridge::BridgeConfig`].
    pub(crate) fn handle(&self) -> MenubarFeed {
        self.feed.clone()
    }

    /// Subscribes to the latest-wins watch channel of feed views.
    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<MenubarFeedView> {
        self.feed.subscribe()
    }

    /// Returns the current feed view without subscribing.
    pub(crate) fn view(&self) -> MenubarFeedView {
        self.feed.view()
    }

    /// Returns the latest accepted guest menu bar snapshot, if reported.
    pub(crate) fn latest(&self) -> Option<Arc<MenuBarSnapshot>> {
        self.feed.latest()
    }

    /// Freshness verdict at `now_unix_ms`.
    pub(crate) fn liveness(&self, now_unix_ms: u64) -> MenubarLiveness {
        menubar_liveness(&self.view(), now_unix_ms)
    }

    /// Whether the last accepted snapshot is at most 3 s old.
    pub(crate) fn is_fresh(&self, now_unix_ms: u64) -> bool {
        self.feed.is_fresh(now_unix_ms)
    }

    /// Whether the feed is stale (including before the first snapshot).
    pub(crate) fn is_stale(&self, now_unix_ms: u64) -> bool {
        self.feed.is_stale(now_unix_ms)
    }

    /// Age of the last accepted snapshot at `now_unix_ms`, or `None` before
    /// any snapshot was accepted.
    pub(crate) fn age_ms(&self, now_unix_ms: u64) -> Option<u64> {
        self.view().age_ms(now_unix_ms)
    }

    /// Full `GET /menubar` JSON response at `now_unix_ms`, if a snapshot has
    /// been accepted.
    pub(crate) fn http_snapshot(&self, now_unix_ms: u64) -> Option<serde_json::Value> {
        self.feed.http_snapshot(now_unix_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::{BridgeMenubarFeed, MenubarLiveness, menubar_liveness, now_unix_ms};
    use reims_guest_bridge::{MenubarApply, MenubarFeed};
    use serde_json::json;

    fn menu_line(inst: &str, seq: u64) -> String {
        json!({
            "v": 1,
            "type": "menubar",
            "inst": inst,
            "seq": seq,
            "t": 1_767_225_600_012_u64,
            "pid": 412,
            "bundle": "com.apple.Terminal",
            "app": "Terminal",
            "menus": [{
                "title": "File",
                "enabled": true,
                "items": [{
                    "title": "New Window",
                    "enabled": true,
                    "shortcut": "⇧⌘N",
                    "children": [{
                        "title": "Open…",
                        "enabled": true
                    }]
                }]
            }]
        })
        .to_string()
    }

    #[test]
    fn menubar_liveness_waits_then_turns_stale_after_three_seconds() {
        let feed = BridgeMenubarFeed::new();
        assert_eq!(feed.liveness(1_000), MenubarLiveness::Waiting);
        assert!(feed.is_stale(1_000));
        assert_eq!(
            feed.handle()
                .apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 10_000),
            MenubarApply::Accepted
        );
        assert_eq!(feed.liveness(10_000), MenubarLiveness::Fresh);
        assert!(feed.is_fresh(13_000));
        assert_eq!(
            feed.liveness(13_000),
            MenubarLiveness::Fresh,
            "exactly 3 s is still fresh"
        );
        assert_eq!(feed.liveness(13_001), MenubarLiveness::Stale);
        assert!(feed.is_stale(13_001));
        assert_eq!(feed.age_ms(13_001), Some(3_001));
        assert_eq!(
            feed.handle()
                .apply_json(menu_line("3fa9c2d1", 2).as_bytes(), 20_000),
            MenubarApply::Accepted
        );
        assert_eq!(feed.liveness(20_000), MenubarLiveness::Fresh);
        assert_eq!(
            menubar_liveness(&feed.view(), 20_000),
            MenubarLiveness::Fresh
        );
    }

    #[test]
    fn menubar_handle_reports_sequence_identity_and_invalid_lines() {
        let feed = BridgeMenubarFeed::new();
        assert_eq!(feed.latest(), None);
        assert_eq!(
            feed.handle()
                .apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 50_000),
            MenubarApply::Accepted
        );
        let latest = feed.latest().expect("snapshot");
        assert_eq!(latest.seq, 1);
        assert_eq!(latest.inst, "3fa9c2d1");
        assert_eq!(latest.app, "Terminal");
        assert_eq!(latest.menus.len(), 1);
        assert_eq!(latest.menus[0].items[0].shortcut.as_deref(), Some("⇧⌘N"));
        assert_eq!(latest.menus[0].items[0].children[0].title, "Open…");
        assert_eq!(latest.received_at_ms, 50_000);

        assert_eq!(
            feed.handle()
                .apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 50_100),
            MenubarApply::StaleSeq
        );
        assert_eq!(
            feed.handle().apply_json(b"not json", 50_200),
            MenubarApply::BadJson
        );
        assert_eq!(
            feed.handle().apply_json(b"{}", 50_300),
            MenubarApply::Invalid
        );
        assert_eq!(
            feed.handle()
                .apply_json(menu_line("aaaaaaaa", 3).as_bytes(), 50_400),
            MenubarApply::Accepted,
            "a new helper instance resets the sequence"
        );
        assert_eq!(
            feed.latest().map(|snapshot| snapshot.inst.clone()),
            Some("aaaaaaaa".to_owned())
        );
        assert_eq!(feed.view().revision, 2);
    }

    #[test]
    fn http_snapshot_exposes_menu_bar_fields_and_freshness_metadata() {
        let feed = BridgeMenubarFeed::new();
        assert_eq!(feed.http_snapshot(1_000), None);
        assert_eq!(
            feed.handle()
                .apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 80_000),
            MenubarApply::Accepted
        );
        let value = feed.http_snapshot(80_250).expect("http snapshot");
        assert_eq!(value["v"], 1);
        assert_eq!(value["inst"], "3fa9c2d1");
        assert_eq!(value["seq"], 1);
        assert_eq!(value["pid"], 412);
        assert_eq!(value["app"], "Terminal");
        assert_eq!(value["stale"], false);
        assert_eq!(value["age_ms"], 250);
        assert_eq!(value["revision"], 1);
        assert_eq!(value["menus"][0]["title"], "File");
        assert_eq!(value["menus"][0]["items"][0]["shortcut"], "⇧⌘N");
        assert!(now_unix_ms() > 0);
    }

    #[test]
    fn menubar_subscribe_receives_the_latest_view_and_shared_handles_stay_equal() {
        let raw = MenubarFeed::new();
        let wrapped = BridgeMenubarFeed::from_feed(raw.clone());
        assert_eq!(raw, wrapped.handle());
        let mut receiver = wrapped.subscribe();
        assert_eq!(receiver.borrow_and_update().revision, 0);
        assert_eq!(
            wrapped
                .handle()
                .apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 5_000),
            MenubarApply::Accepted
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
        let default = BridgeMenubarFeed::default();
        assert_eq!(default.liveness(1), MenubarLiveness::Waiting);
    }

    #[test]
    fn session_accessors_expose_the_attached_menubar_feed() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        assert!(crate::bridge::sessions::active_menubar_feed(&studio).is_none());
        let wrapper = BridgeMenubarFeed::new();
        assert_eq!(
            wrapper
                .handle()
                .apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 1_000),
            MenubarApply::Accepted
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
                windows_feed: None,
                menubar_feed: Some(wrapper.clone()),
                apps_jobs: None,
                drag_in: None,
            },
        );
        let exposed =
            crate::bridge::sessions::active_menubar_feed(&studio).expect("active menu feed");
        assert_eq!(exposed.latest().map(|snapshot| snapshot.seq), Some(1));
        assert!(crate::bridge::sessions::menubar_feed(&studio, &studio.vm.name).is_some());
        assert!(crate::bridge::sessions::menubar_feed(&studio, "missing-vm").is_none());
    }

    #[test]
    fn bridge_setup_attaches_a_menubar_feed_handle() {
        let directory = tempfile::tempdir().expect("temp dir");
        let params = crate::bridge::config::BridgeSetupParams {
            root: directory.path().to_path_buf(),
            vm_name: String::from("menubar-vm"),
            port: 8080,
            guest_tools: false,
            clipboard_policy: reims_core::prelude::ClipboardPolicy::default(),
            dns_config: reims_core::prelude::DnsConfig::off(),
            network_mode: reims_core::prelude::NetworkMode::Nat,
            install_secret: None,
            drag_token: None,
            drag_in: None,
            shared_folders: Vec::new(),
            prepare_payload: false,
            pkg_helper: false,
            apps_jobs: None,
        };
        let setup = crate::bridge::config::build(&params).expect("bridge setup");
        let config_feed = setup.config.menubar_feed.clone().expect("attached feed");
        assert_eq!(config_feed, setup.menubar_feed.handle());
        assert_eq!(
            config_feed.apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 1_000),
            MenubarApply::Accepted
        );
        assert_eq!(
            setup
                .menubar_feed
                .latest()
                .map(|snapshot| snapshot.app.clone()),
            Some(String::from("Terminal"))
        );
    }
}
