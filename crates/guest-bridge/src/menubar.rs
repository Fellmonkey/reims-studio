//! `/menubar` v1 feed: holds the latest guest AX menu bar snapshot.
//!
//! The helper emits full snapshot lines only (`{"v":1,"type":"menubar",...}`)
//! on a menu sequence independent of `/windows`. The feed is in-process state
//! owned by a [`BridgeConfig`]; when it is absent both HTTP routes answer
//! `503`. The `/windows` v2 schema and merge logic are untouched.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::watch;

use reims_stream::types::MenuBarSnapshot;

use crate::http::respond;
use crate::{BridgeConfig, BridgeError, State};

/// Maximum accepted `POST /menubar` body in bytes.
pub const MAX_MENUBAR_BYTES: usize = 128 * 1024;
/// Age after which a feed with no accepted snapshot is stale, in milliseconds.
pub const MENUBAR_STALE_AFTER_MS: u64 = 3_000;

/// Result of feeding one `/menubar` v1 line into [`MenubarFeed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenubarApply {
    /// The snapshot was accepted and advanced the feed.
    Accepted,
    /// The body was not valid JSON.
    BadJson,
    /// The JSON body violated the v1 schema or a field limit.
    Invalid,
    /// The body exceeded [`MAX_MENUBAR_BYTES`].
    TooLarge,
    /// A sequence at or below the last accepted sequence for this helper
    /// instance arrived (`409 {"error":"stale_seq"}`).
    StaleSeq,
}

/// Alias spelling for [`MenubarApply`].
pub type MenuBarApply = MenubarApply;

/// Watchable view of the `/menubar` feed for in-process consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenubarFeedView {
    /// Grows by one for every accepted menu bar snapshot.
    pub revision: u64,
    /// Latest accepted menu bar snapshot, if any.
    pub snapshot: Option<Arc<MenuBarSnapshot>>,
    /// Host clock time of the last accepted snapshot.
    pub last_rx_unix_ms: u64,
}

/// Alias spelling for [`MenubarFeedView`].
pub type MenuBarFeedView = MenubarFeedView;

impl MenubarFeedView {
    /// Age in milliseconds of the last accepted snapshot at `now_unix_ms`,
    /// or `None` before any snapshot was accepted.
    #[must_use]
    pub fn age_ms(&self, now_unix_ms: u64) -> Option<u64> {
        (self.last_rx_unix_ms != 0).then(|| now_unix_ms.saturating_sub(self.last_rx_unix_ms))
    }

    /// Whether a snapshot was accepted and its age is at most
    /// [`MENUBAR_STALE_AFTER_MS`].
    #[must_use]
    pub fn is_fresh(&self, now_unix_ms: u64) -> bool {
        self.age_ms(now_unix_ms)
            .is_some_and(|age| age <= MENUBAR_STALE_AFTER_MS)
    }

    /// The inverse of [`Self::is_fresh`]: stale before the first snapshot or
    /// once the last accepted snapshot is older than
    /// [`MENUBAR_STALE_AFTER_MS`].
    #[must_use]
    pub fn is_stale(&self, now_unix_ms: u64) -> bool {
        !self.is_fresh(now_unix_ms)
    }
}

/// Shared `/menubar` v1 state with a watch channel for in-process consumers.
///
/// Clones share the same feed; the watch receiver always holds the latest
/// [`MenubarFeedView`] (latest-wins).
#[derive(Clone)]
pub struct MenubarFeed {
    inner: Arc<FeedInner>,
}

/// Alias spelling for [`MenubarFeed`].
pub type MenuBarFeed = MenubarFeed;

impl std::fmt::Debug for MenubarFeed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("MenubarFeed")
    }
}

impl PartialEq for MenubarFeed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for MenubarFeed {}

impl Default for MenubarFeed {
    fn default() -> Self {
        Self::new()
    }
}

struct FeedInner {
    state: Mutex<FeedState>,
    watch: watch::Sender<MenubarFeedView>,
}

#[derive(Debug, Default)]
struct FeedState {
    /// Helper instance id of the last accepted snapshot.
    inst: Option<String>,
    last_seq: u64,
    snapshot: Option<Arc<MenuBarSnapshot>>,
    last_rx_ms: u64,
    revision: u64,
}

impl FeedState {
    fn view(&self) -> MenubarFeedView {
        MenubarFeedView {
            revision: self.revision,
            snapshot: self.snapshot.clone(),
            last_rx_unix_ms: self.last_rx_ms,
        }
    }
}

impl MenubarFeed {
    /// Creates an empty feed: no snapshot, revision 0, never reported.
    #[must_use]
    pub fn new() -> Self {
        let (watch, _receiver) = watch::channel(MenubarFeedView {
            revision: 0,
            snapshot: None,
            last_rx_unix_ms: 0,
        });
        Self {
            inner: Arc::new(FeedInner {
                state: Mutex::new(FeedState::default()),
                watch,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FeedState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Subscribes to the latest-wins watch channel of feed views.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<MenubarFeedView> {
        self.inner.watch.subscribe()
    }

    /// Returns the current feed view without subscribing.
    #[must_use]
    pub fn view(&self) -> MenubarFeedView {
        self.inner.watch.borrow().clone()
    }

    /// Returns the latest accepted menu bar snapshot, if any.
    #[must_use]
    pub fn latest(&self) -> Option<Arc<MenuBarSnapshot>> {
        self.lock().snapshot.clone()
    }

    /// Whether a snapshot was accepted and is at most
    /// [`MENUBAR_STALE_AFTER_MS`] old at `now_unix_ms`.
    #[must_use]
    pub fn is_fresh(&self, now_unix_ms: u64) -> bool {
        self.view().is_fresh(now_unix_ms)
    }

    /// Whether the feed is stale at `now_unix_ms` (also stale before the
    /// first accepted snapshot).
    #[must_use]
    pub fn is_stale(&self, now_unix_ms: u64) -> bool {
        self.view().is_stale(now_unix_ms)
    }

    /// Full `GET /menubar` response body (snapshot fields plus `v`, `stale`,
    /// `age_ms` and `revision`), or `None` before the first accepted
    /// snapshot.
    #[must_use]
    pub fn http_snapshot(&self, now_unix_ms: u64) -> Option<Value> {
        let state = self.lock();
        let snapshot = state.snapshot.as_ref()?;
        let age_ms = now_unix_ms.saturating_sub(state.last_rx_ms);
        let mut value = serde_json::to_value(snapshot.as_ref()).ok()?;
        let object = value.as_object_mut()?;
        object.insert(String::from("v"), serde_json::json!(1));
        object.insert(
            String::from("stale"),
            serde_json::json!(age_ms > MENUBAR_STALE_AFTER_MS),
        );
        object.insert(String::from("age_ms"), serde_json::json!(age_ms));
        object.insert(String::from("revision"), serde_json::json!(state.revision));
        Some(value)
    }

    /// Parses and applies one `/menubar` v1 JSON line at host clock time
    /// `now_unix_ms`. Full snapshots only: a new helper instance replaces the
    /// previous state (resetting the sequence watermark), the same instance
    /// must advance `seq`, and a `seq` at or below the watermark is refused
    /// as stale. Subscribers wake only when the feed actually changed.
    pub fn apply_json(&self, body: &[u8], now_unix_ms: u64) -> MenubarApply {
        if body.len() > MAX_MENUBAR_BYTES {
            return MenubarApply::TooLarge;
        }
        let mut value: Value = match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return MenubarApply::BadJson,
        };
        let Some(object) = value.as_object_mut() else {
            return MenubarApply::Invalid;
        };
        if object.get("v").and_then(Value::as_u64) != Some(1)
            || object.get("type").and_then(Value::as_str) != Some("menubar")
        {
            return MenubarApply::Invalid;
        }
        object.remove("v");
        object.remove("type");
        let snapshot: MenuBarSnapshot = match serde_json::from_value(value) {
            Ok(snapshot) => snapshot,
            Err(_) => return MenubarApply::Invalid,
        };
        let snapshot = match snapshot.normalized() {
            Ok(mut snapshot) => {
                snapshot.received_at_ms = now_unix_ms;
                snapshot
            }
            Err(_) => return MenubarApply::Invalid,
        };
        let mut state = self.lock();
        if state.inst.as_deref() == Some(snapshot.inst.as_str()) && snapshot.seq <= state.last_seq {
            return MenubarApply::StaleSeq;
        }
        state.inst = Some(snapshot.inst.clone());
        state.last_seq = snapshot.seq;
        state.snapshot = Some(Arc::new(snapshot));
        state.last_rx_ms = now_unix_ms;
        state.revision = state.revision.saturating_add(1);
        let _ = self.inner.watch.send_replace(state.view());
        MenubarApply::Accepted
    }
}

impl BridgeConfig {
    /// Installs the `/menubar` v1 feed. `None` (the default) makes `GET` and
    /// `POST /menubar` answer `503`.
    #[must_use]
    pub fn with_menubar_feed(mut self, menubar_feed: Option<MenubarFeed>) -> Self {
        self.menubar_feed = menubar_feed;
        self
    }
}

/// `POST /menubar`: accepts one full menu bar v1 snapshot line.
pub(crate) async fn handle_post(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    let Some(feed) = state.menubar_feed.as_ref() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"menubar feed disabled",
        )
        .await;
    };
    if body.len() > MAX_MENUBAR_BYTES {
        return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
    }
    match feed.apply_json(body, now_unix_ms()) {
        MenubarApply::Accepted => respond(stream, "204 No Content", "text/plain", b"").await,
        MenubarApply::BadJson => {
            respond(stream, "400 Bad Request", "text/plain", b"bad json").await
        }
        MenubarApply::Invalid => respond(stream, "400 Bad Request", "text/plain", b"invalid").await,
        MenubarApply::TooLarge => {
            respond(stream, "413 Payload Too Large", "text/plain", b"too large").await
        }
        MenubarApply::StaleSeq => {
            respond(
                stream,
                "409 Conflict",
                "application/json",
                br#"{"error":"stale_seq"}"#,
            )
            .await
        }
    }
}

/// `GET /menubar`: current menu bar snapshot with freshness metadata.
pub(crate) async fn handle_get(stream: &mut TcpStream, state: &State) -> Result<(), BridgeError> {
    let Some(feed) = state.menubar_feed.as_ref() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"menubar feed disabled",
        )
        .await;
    };
    match feed.http_snapshot(now_unix_ms()) {
        Some(value) => {
            let body = serde_json::to_vec(&value).unwrap_or_default();
            respond(stream, "200 OK", "application/json", &body).await
        }
        None => respond(stream, "404 Not Found", "text/plain", b"not reported").await,
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}
