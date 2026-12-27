//! `/windows` v2 feed: merges guest `wingeom` snapshots, deltas,
//! heartbeats and NSWorkspace events into one watchable state.
//!
//! The wire schema and merge rules are the `/windows` v2 contract from
//! the rootless protocol document. The feed is in-process state owned by
//! a [`BridgeConfig`]; when it is absent the two HTTP routes answer `503`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::watch;

use reims_stream::types::{MAX_WINDOWS, MenuBarSlot, WindowEvent, WindowInfo, WindowSnapshot};

use crate::http::respond;
use crate::{BridgeConfig, BridgeError, State};

/// Maximum accepted `POST /windows` body in bytes.
pub const MAX_WINDOWS_BYTES: usize = 256 * 1024;
/// Age after which a feed with no accepted message is stale, in milliseconds.
pub const WINDOWS_STALE_AFTER_MS: u64 = 3_000;
/// Byte limit for `inst`, `arch`, event `bundle` and event `app`.
const MAX_HEADER_STRING_BYTES: usize = 128;

/// Result of feeding one `/windows` v2 message into [`WindowsFeed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsApply {
    /// The message was accepted, including idempotent duplicates.
    Accepted,
    /// The body was not valid JSON.
    BadJson,
    /// The JSON body violated the v2 schema or a field limit.
    Invalid,
    /// The body exceeded [`MAX_WINDOWS_BYTES`].
    TooLarge,
    /// A delta arrived out of sequence (`409 {"error":"seq_gap"}`).
    SeqGap,
    /// A non-snapshot message arrived for an instance without a base
    /// snapshot (`409 {"error":"need_snap"}`).
    NeedSnap,
}

/// Watchable view of the `/windows` feed for in-process consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsFeedView {
    /// Grows by one for every accepted snap, delta, heartbeat or event.
    pub revision: u64,
    /// Latest merged snapshot (normalized with `z == index`), if any.
    pub snapshot: Option<Arc<WindowSnapshot>>,
    /// Host clock time of the last accepted message of any type.
    pub last_rx_unix_ms: u64,
    /// Last accepted NSWorkspace event, if any.
    pub last_event: Option<WindowEvent>,
    /// Feed revision at which [`Self::last_event`] was last updated.
    pub last_event_revision: u64,
}

impl WindowsFeedView {
    /// Age in milliseconds of the last accepted message at `now_unix_ms`,
    /// or `None` before any message was accepted.
    #[must_use]
    pub fn age_ms(&self, now_unix_ms: u64) -> Option<u64> {
        (self.last_rx_unix_ms != 0).then(|| now_unix_ms.saturating_sub(self.last_rx_unix_ms))
    }

    /// Whether at least one message was accepted and its age is at most
    /// [`WINDOWS_STALE_AFTER_MS`].
    #[must_use]
    pub fn is_fresh(&self, now_unix_ms: u64) -> bool {
        self.age_ms(now_unix_ms)
            .is_some_and(|age| age <= WINDOWS_STALE_AFTER_MS)
    }

    /// The inverse of [`Self::is_fresh`]: stale before the first message
    /// or once the last message is older than [`WINDOWS_STALE_AFTER_MS`].
    #[must_use]
    pub fn is_stale(&self, now_unix_ms: u64) -> bool {
        !self.is_fresh(now_unix_ms)
    }
}

/// Shared `/windows` v2 state with a watch channel for in-process consumers.
///
/// Clones share the same feed; the watch receiver always holds the latest
/// [`WindowsFeedView`] (latest-wins).
#[derive(Clone)]
pub struct WindowsFeed {
    inner: Arc<FeedInner>,
}

impl std::fmt::Debug for WindowsFeed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("WindowsFeed")
    }
}

impl PartialEq for WindowsFeed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for WindowsFeed {}

impl Default for WindowsFeed {
    fn default() -> Self {
        Self::new()
    }
}

struct FeedInner {
    state: Mutex<FeedState>,
    watch: watch::Sender<WindowsFeedView>,
}

#[derive(Debug, Default)]
struct FeedState {
    /// Instance id of the base snapshot (cleared only with a new base snap).
    inst: Option<String>,
    last_seq: u64,
    snapshot: Option<Arc<WindowSnapshot>>,
    last_rx_ms: u64,
    revision: u64,
    last_event: Option<WindowEvent>,
    last_event_revision: u64,
    /// Guest `t` of the last accepted snap or delta.
    last_t_ms: u64,
    /// Last accepted header `sr` flag (not part of `WindowSnapshot`).
    sr: bool,
}

impl FeedState {
    fn view(&self) -> WindowsFeedView {
        WindowsFeedView {
            revision: self.revision,
            snapshot: self.snapshot.clone(),
            last_rx_unix_ms: self.last_rx_ms,
            last_event: self.last_event.clone(),
            last_event_revision: self.last_event_revision,
        }
    }
}

impl WindowsFeed {
    /// Creates an empty feed: no snapshot, revision 0, never reported.
    #[must_use]
    pub fn new() -> Self {
        let (watch, _receiver) = watch::channel(WindowsFeedView {
            revision: 0,
            snapshot: None,
            last_rx_unix_ms: 0,
            last_event: None,
            last_event_revision: 0,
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
    pub fn subscribe(&self) -> watch::Receiver<WindowsFeedView> {
        self.inner.watch.subscribe()
    }

    /// Returns the current feed view without subscribing.
    #[must_use]
    pub fn view(&self) -> WindowsFeedView {
        self.inner.watch.borrow().clone()
    }

    /// Returns the latest merged snapshot, if a base snapshot was accepted.
    #[must_use]
    pub fn latest(&self) -> Option<Arc<WindowSnapshot>> {
        self.lock().snapshot.clone()
    }

    /// Whether at least one message was accepted and is at most
    /// [`WINDOWS_STALE_AFTER_MS`] old at `now_unix_ms`.
    #[must_use]
    pub fn is_fresh(&self, now_unix_ms: u64) -> bool {
        self.view().is_fresh(now_unix_ms)
    }

    /// Whether the feed is stale at `now_unix_ms` (also stale before the
    /// first accepted message).
    #[must_use]
    pub fn is_stale(&self, now_unix_ms: u64) -> bool {
        self.view().is_stale(now_unix_ms)
    }

    /// Full `GET /windows` response body (`v/inst/seq/t/disp/scale/
    /// front_pid/sr/menubar/windows/stale/age_ms/revision`), or `None`
    /// while no snapshot has been accepted.
    #[must_use]
    pub fn http_snapshot(&self, now_unix_ms: u64) -> Option<serde_json::Value> {
        let state = self.lock();
        let snapshot = state.snapshot.as_ref()?;
        let age_ms = now_unix_ms.saturating_sub(state.last_rx_ms);
        let mut value = serde_json::to_value(snapshot.as_ref()).ok()?;
        let object = value.as_object_mut()?;
        object.insert(String::from("v"), serde_json::json!(2));
        object.insert(String::from("seq"), serde_json::json!(state.last_seq));
        object.insert(String::from("t"), serde_json::json!(state.last_t_ms));
        object.insert(String::from("sr"), serde_json::json!(state.sr));
        object.insert(
            String::from("stale"),
            serde_json::json!(age_ms > WINDOWS_STALE_AFTER_MS),
        );
        object.insert(String::from("age_ms"), serde_json::json!(age_ms));
        object.insert(String::from("revision"), serde_json::json!(state.revision));
        Some(value)
    }

    /// Parses and applies one `/windows` v2 JSON message at host clock
    /// time `now_unix_ms`. State changes are atomic and wake subscribers
    /// only when the feed actually changed.
    pub fn apply_json(&self, body: &[u8], now_unix_ms: u64) -> WindowsApply {
        if body.len() > MAX_WINDOWS_BYTES {
            return WindowsApply::TooLarge;
        }
        let value: serde_json::Value = match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return WindowsApply::BadJson,
        };
        let parsed = match parse_message(value, now_unix_ms) {
            Ok(parsed) => parsed,
            Err(outcome) => return outcome,
        };
        let mut state = self.lock();
        let (outcome, changed) = apply_parsed(&mut state, parsed, now_unix_ms);
        if changed {
            let _ = self.inner.watch.send_replace(state.view());
        }
        outcome
    }
}

impl BridgeConfig {
    /// Installs the `/windows` v2 feed. `None` (the default) makes
    /// `GET` and `POST /windows` answer `503`.
    #[must_use]
    pub fn with_windows_feed(mut self, windows_feed: Option<WindowsFeed>) -> Self {
        self.windows_feed = windows_feed;
        self
    }
}

/// `POST /windows`: accepts one wingeom v2 JSON message.
pub(crate) async fn handle_post(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    let Some(feed) = state.windows_feed.as_ref() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"windows feed disabled",
        )
        .await;
    };
    if body.len() > MAX_WINDOWS_BYTES {
        return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
    }
    match feed.apply_json(body, now_unix_ms()) {
        WindowsApply::Accepted => respond(stream, "204 No Content", "text/plain", b"").await,
        WindowsApply::BadJson => {
            respond(stream, "400 Bad Request", "text/plain", b"bad json").await
        }
        WindowsApply::Invalid => respond(stream, "400 Bad Request", "text/plain", b"invalid").await,
        WindowsApply::TooLarge => {
            respond(stream, "413 Payload Too Large", "text/plain", b"too large").await
        }
        WindowsApply::SeqGap => {
            respond(
                stream,
                "409 Conflict",
                "application/json",
                br#"{"error":"seq_gap"}"#,
            )
            .await
        }
        WindowsApply::NeedSnap => {
            respond(
                stream,
                "409 Conflict",
                "application/json",
                br#"{"error":"need_snap"}"#,
            )
            .await
        }
    }
}

/// `GET /windows`: current merged snapshot with freshness metadata.
pub(crate) async fn handle_get(stream: &mut TcpStream, state: &State) -> Result<(), BridgeError> {
    let Some(feed) = state.windows_feed.as_ref() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"windows feed disabled",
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

/// Validated incoming message, before touching feed state.
enum ParsedMessage {
    Hello {
        inst: String,
        seq: u64,
    },
    Snap {
        snapshot: WindowSnapshot,
        t: u64,
        sr: bool,
    },
    Delta(DeltaMsg),
    Heartbeat {
        inst: String,
        seq: u64,
    },
    Event {
        inst: String,
        seq: u64,
        event: WindowEvent,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HelloMsg {
    v: u32,
    #[serde(rename = "type")]
    _kind: String,
    inst: String,
    seq: u64,
    #[serde(rename = "t")]
    _t: u64,
    arch: String,
    #[serde(rename = "sr")]
    _sr: bool,
    disp: [u32; 2],
    scale: f32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapMsg {
    v: u32,
    #[serde(rename = "type")]
    _kind: String,
    inst: String,
    seq: u64,
    t: u64,
    disp: [u32; 2],
    scale: f32,
    front_pid: Option<i32>,
    sr: bool,
    #[serde(default)]
    menubar: Option<MenuBarSlot>,
    #[serde(default, rename = "truncated")]
    _truncated: bool,
    windows: Vec<WindowInfo>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeltaMsg {
    v: u32,
    #[serde(rename = "type")]
    _kind: String,
    inst: String,
    seq: u64,
    t: u64,
    disp: [u32; 2],
    scale: f32,
    front_pid: Option<i32>,
    sr: bool,
    #[serde(default)]
    menubar: Option<MenuBarSlot>,
    put: Vec<WindowInfo>,
    del: Vec<u32>,
    #[serde(default)]
    order: Option<Vec<u32>>,
    #[serde(default, rename = "truncated")]
    _truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeartbeatMsg {
    v: u32,
    #[serde(rename = "type")]
    _kind: String,
    inst: String,
    seq: u64,
    #[serde(rename = "t")]
    _t: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppEventMsg {
    v: u32,
    #[serde(rename = "type")]
    _kind: String,
    inst: String,
    seq: u64,
    #[serde(rename = "t")]
    _t: u64,
    pid: i32,
    bundle: String,
    app: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpaceEventMsg {
    v: u32,
    #[serde(rename = "type")]
    _kind: String,
    inst: String,
    seq: u64,
    #[serde(rename = "t")]
    _t: u64,
    space_id: u64,
}

fn valid_text(value: &str, allow_empty: bool) -> bool {
    value.len() <= MAX_HEADER_STRING_BYTES
        && !value.chars().any(char::is_control)
        && (allow_empty || !value.trim().is_empty())
}

fn valid_inst(inst: &str) -> bool {
    valid_text(inst, false)
}

fn valid_display(disp: [u32; 2]) -> bool {
    disp[0] > 0 && disp[1] > 0
}

fn valid_scale(scale: f32) -> bool {
    scale.is_finite() && (0.5..=8.0).contains(&scale)
}

fn valid_menubar(menubar: Option<MenuBarSlot>) -> bool {
    menubar.is_none_or(|slot| slot.h > 0 && slot.x0 < slot.x1)
}

fn parse_message(
    value: serde_json::Value,
    now_unix_ms: u64,
) -> Result<ParsedMessage, WindowsApply> {
    let Some(kind) = value
        .as_object()
        .and_then(|object| object.get("type"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
    else {
        return Err(WindowsApply::Invalid);
    };
    match kind.as_str() {
        "hello" => {
            let msg: HelloMsg = parse_struct(value)?;
            if msg.v != 2
                || !valid_inst(&msg.inst)
                || !valid_text(&msg.arch, false)
                || !valid_display(msg.disp)
                || !valid_scale(msg.scale)
            {
                return Err(WindowsApply::Invalid);
            }
            Ok(ParsedMessage::Hello {
                inst: msg.inst,
                seq: msg.seq,
            })
        }
        "snap" => {
            let msg: SnapMsg = parse_struct(value)?;
            if msg.v != 2 || !valid_inst(&msg.inst) || !valid_menubar(msg.menubar) {
                return Err(WindowsApply::Invalid);
            }
            let snapshot = WindowSnapshot {
                seq: msg.seq,
                inst: msg.inst,
                disp: msg.disp,
                scale: msg.scale,
                front_pid: msg.front_pid,
                menubar: msg.menubar,
                windows: msg.windows,
                received_at_ms: now_unix_ms,
            }
            .normalized()
            .map_err(|_| WindowsApply::Invalid)?;
            Ok(ParsedMessage::Snap {
                snapshot,
                t: msg.t,
                sr: msg.sr,
            })
        }
        "delta" => {
            let mut msg: DeltaMsg = parse_struct(value)?;
            if msg.v != 2
                || !valid_inst(&msg.inst)
                || !valid_menubar(msg.menubar)
                || msg.put.len() > MAX_WINDOWS
                || msg.del.len() > MAX_WINDOWS
                || msg
                    .order
                    .as_ref()
                    .is_some_and(|order| order.len() > MAX_WINDOWS)
            {
                return Err(WindowsApply::Invalid);
            }
            // Validate the put entries and the header with the shared
            // snapshot validator; keep the normalized entries for merging.
            let put = std::mem::take(&mut msg.put);
            let validated = WindowSnapshot {
                seq: msg.seq,
                inst: msg.inst.clone(),
                disp: msg.disp,
                scale: msg.scale,
                front_pid: msg.front_pid,
                menubar: msg.menubar,
                windows: put,
                received_at_ms: 0,
            }
            .normalized()
            .map_err(|_| WindowsApply::Invalid)?;
            msg.put = validated.windows;
            let mut seen_del = HashSet::with_capacity(msg.del.len());
            if msg.del.iter().any(|id| *id == 0 || !seen_del.insert(*id)) {
                return Err(WindowsApply::Invalid);
            }
            if let Some(order) = &msg.order {
                let mut seen_order = HashSet::with_capacity(order.len());
                if order.iter().any(|id| *id == 0 || !seen_order.insert(*id)) {
                    return Err(WindowsApply::Invalid);
                }
            }
            Ok(ParsedMessage::Delta(msg))
        }
        "hb" => {
            let msg: HeartbeatMsg = parse_struct(value)?;
            if msg.v != 2 || !valid_inst(&msg.inst) {
                return Err(WindowsApply::Invalid);
            }
            Ok(ParsedMessage::Heartbeat {
                inst: msg.inst,
                seq: msg.seq,
            })
        }
        "activate" | "launch" | "terminate" => {
            let msg: AppEventMsg = parse_struct(value)?;
            if msg.v != 2
                || !valid_inst(&msg.inst)
                || !valid_text(&msg.bundle, true)
                || !valid_text(&msg.app, false)
            {
                return Err(WindowsApply::Invalid);
            }
            let event = match kind.as_str() {
                "activate" => WindowEvent::Activate {
                    pid: msg.pid,
                    bundle: msg.bundle,
                    app: msg.app,
                },
                "launch" => WindowEvent::Launch {
                    pid: msg.pid,
                    bundle: msg.bundle,
                    app: msg.app,
                },
                _ => WindowEvent::Terminate {
                    pid: msg.pid,
                    bundle: msg.bundle,
                    app: msg.app,
                },
            };
            Ok(ParsedMessage::Event {
                inst: msg.inst,
                seq: msg.seq,
                event,
            })
        }
        "space" => {
            let msg: SpaceEventMsg = parse_struct(value)?;
            if msg.v != 2 || !valid_inst(&msg.inst) {
                return Err(WindowsApply::Invalid);
            }
            Ok(ParsedMessage::Event {
                inst: msg.inst,
                seq: msg.seq,
                event: WindowEvent::Space {
                    space_id: msg.space_id,
                },
            })
        }
        _ => Err(WindowsApply::Invalid),
    }
}

fn parse_struct<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
) -> Result<T, WindowsApply> {
    serde_json::from_value(value).map_err(|_| WindowsApply::Invalid)
}

fn apply_parsed(
    state: &mut FeedState,
    parsed: ParsedMessage,
    now_unix_ms: u64,
) -> (WindowsApply, bool) {
    match parsed {
        ParsedMessage::Hello { inst, seq } => {
            // A hello from a new run resets the expected sequence; it does
            // not replace the last merged snapshot (window state).
            if state.inst.as_deref() != Some(inst.as_str()) {
                state.last_seq = seq;
            }
            state.last_rx_ms = now_unix_ms;
            (WindowsApply::Accepted, true)
        }
        ParsedMessage::Heartbeat { inst, seq } => {
            if state.inst.as_deref() != Some(inst.as_str()) {
                return (WindowsApply::NeedSnap, false);
            }
            if seq <= state.last_seq {
                return (WindowsApply::Accepted, false);
            }
            state.last_seq = seq;
            state.last_rx_ms = now_unix_ms;
            state.revision = state.revision.saturating_add(1);
            (WindowsApply::Accepted, true)
        }
        ParsedMessage::Event { inst, seq, event } => {
            if state.inst.as_deref() != Some(inst.as_str()) {
                return (WindowsApply::NeedSnap, false);
            }
            if seq <= state.last_seq {
                return (WindowsApply::Accepted, false);
            }
            state.last_seq = seq;
            state.last_rx_ms = now_unix_ms;
            state.revision = state.revision.saturating_add(1);
            state.last_event = Some(event);
            state.last_event_revision = state.revision;
            (WindowsApply::Accepted, true)
        }
        ParsedMessage::Snap { snapshot, t, sr } => {
            let new_inst = state.inst.as_deref() != Some(snapshot.inst.as_str());
            if !new_inst && snapshot.seq <= state.last_seq {
                return (WindowsApply::Accepted, false);
            }
            state.inst = Some(snapshot.inst.clone());
            state.last_seq = snapshot.seq;
            state.snapshot = Some(Arc::new(snapshot));
            state.last_rx_ms = now_unix_ms;
            state.revision = state.revision.saturating_add(1);
            state.last_t_ms = t;
            state.sr = sr;
            (WindowsApply::Accepted, true)
        }
        ParsedMessage::Delta(msg) => {
            if state.inst.as_deref() != Some(msg.inst.as_str()) {
                return (WindowsApply::NeedSnap, false);
            }
            let Some(current) = state.snapshot.clone() else {
                return (WindowsApply::NeedSnap, false);
            };
            if msg.seq <= state.last_seq {
                return (WindowsApply::Accepted, false);
            }
            if state.last_seq.checked_add(1) != Some(msg.seq) {
                return (WindowsApply::SeqGap, false);
            }
            let next = match merge_delta(&current, &msg, now_unix_ms) {
                Ok(next) => next,
                Err(outcome) => return (outcome, false),
            };
            state.inst = Some(msg.inst);
            state.last_seq = msg.seq;
            state.snapshot = Some(Arc::new(next));
            state.last_rx_ms = now_unix_ms;
            state.revision = state.revision.saturating_add(1);
            state.last_t_ms = msg.t;
            state.sr = msg.sr;
            (WindowsApply::Accepted, true)
        }
    }
}

fn merge_delta(
    current: &WindowSnapshot,
    msg: &DeltaMsg,
    now_unix_ms: u64,
) -> Result<WindowSnapshot, WindowsApply> {
    let deleted: HashSet<u32> = msg.del.iter().copied().collect();
    let mut windows: Vec<WindowInfo> = current
        .windows
        .iter()
        .filter(|window| !deleted.contains(&window.id))
        .cloned()
        .collect();
    let has_order = msg.order.is_some();
    let mut added = false;
    for put in &msg.put {
        if let Some(existing) = windows.iter_mut().find(|window| window.id == put.id) {
            *existing = put.clone();
        } else {
            added = true;
            windows.push(put.clone());
        }
    }
    if added && !has_order {
        return Err(WindowsApply::Invalid);
    }
    if let Some(order) = &msg.order {
        if order.len() != windows.len() {
            return Err(WindowsApply::Invalid);
        }
        let mut by_id: HashMap<u32, WindowInfo> = windows
            .into_iter()
            .map(|window| (window.id, window))
            .collect();
        let mut ordered = Vec::with_capacity(order.len());
        for id in order {
            let Some(window) = by_id.remove(id) else {
                return Err(WindowsApply::Invalid);
            };
            ordered.push(window);
        }
        if !by_id.is_empty() {
            return Err(WindowsApply::Invalid);
        }
        windows = ordered;
    }
    let mut next = current.clone();
    next.seq = msg.seq;
    next.inst = msg.inst.clone();
    next.disp = msg.disp;
    next.scale = msg.scale;
    next.front_pid = msg.front_pid;
    next.menubar = msg.menubar;
    next.windows = windows;
    next.received_at_ms = now_unix_ms;
    next.normalized().map_err(|_| WindowsApply::Invalid)
}
