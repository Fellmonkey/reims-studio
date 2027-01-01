//! `wingeom` v2 NDJSON framing and forward decisions for the guest agent.
//!
//! The helper binary (`wingeom --v2`) prints compact JSON lines on stdout:
//! `hello`, `snap`, `delta`, `hb` and the `NSWorkspace` events
//! `activate`/`launch`/`terminate`/`space` (see the guest protocol). This
//! module owns the pure, sans-I/O half of the reader:
//!
//! * [`NdjsonFramer`] splits arbitrary stdout chunks into complete lines,
//!   dropping lines over the 120 KiB wire cap and invalid UTF-8;
//! * [`WingeomFeed`] validates each v2 envelope and decides what to forward:
//!   every valid v2 line goes to `POST /windows`, separate
//!   `{"v":1,"type":"menubar",...}` menu bar lines go raw to `POST /menubar`
//!   without touching the window tracker, old v1 lines (from a pre-v2 helper
//!   binary) go to the legacy `POST /active-window` unchanged, and
//!   snapshots/deltas also produce a compact `POST /active-window` summary
//!   (front app + window count) when that summary changes;
//! * [`WindowsPostGate`] pauses `POST /windows` for a few seconds when the
//!   bridge answers `404`/`503` (an older bridge or a disabled feed) so a
//!   v2 helper does not hammer a missing route while legacy summaries keep
//!   flowing; [`MenubarPostGate`] applies the same backoff to `/menubar`.
//!
//! All state transitions are deterministic, so the fixture sequence
//! `crates/stream/tests/fixtures/wingeom.ndjson` can be replayed in tests.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

/// Maximum complete NDJSON line accepted from the helper (bytes before the
/// newline).
pub const MAX_LINE_BYTES: usize = 120 * 1024;
/// Maximum body the bridge accepts on `POST /windows`.
pub const MAX_WINDOWS_BYTES: usize = 256 * 1024;
/// Maximum body the legacy bridge accepts on `POST /active-window`.
pub const MAX_ACTIVE_WINDOW_BYTES: usize = 16 * 1024;
/// Maximum windows in one snapshot (the wire cap).
pub const MAX_WINDOWS: usize = 256;
/// Pause applied to `POST /windows` after a `404` or `503` response.
pub const WINDOWS_UNSUPPORTED_BACKOFF: Duration = Duration::from_secs(5);
/// Pause applied to `POST /menubar` after a `404` or `503` response.
pub const MENUBAR_UNSUPPORTED_BACKOFF: Duration = WINDOWS_UNSUPPORTED_BACKOFF;

/// Splits arbitrary stdout byte chunks into complete NDJSON lines.
///
/// A line is returned without its `\n` (and optional trailing `\r`) once the
/// newline arrives; lines longer than [`MAX_LINE_BYTES`] are discarded
/// through their newline, invalid UTF-8 lines are skipped, and empty lines
/// are ignored. State carries across chunks, so a line may be split at any
/// byte boundary.
#[derive(Debug, Default)]
pub struct NdjsonFramer {
    pending: Vec<u8>,
    discarding: bool,
}

impl NdjsonFramer {
    /// Creates an empty framer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one stdout chunk and returns every line completed by it.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut rest = chunk;
        while !rest.is_empty() {
            if self.discarding {
                let Some(position) = rest.iter().position(|&byte| byte == b'\n') else {
                    break;
                };
                self.discarding = false;
                rest = &rest[position + 1..];
                continue;
            }
            if let Some(position) = rest.iter().position(|&byte| byte == b'\n') {
                let piece = &rest[..position];
                rest = &rest[position + 1..];
                if self.pending.len() + piece.len() > MAX_LINE_BYTES {
                    self.pending.clear();
                    continue;
                }
                self.pending.extend_from_slice(piece);
                let raw = std::mem::take(&mut self.pending);
                let Ok(text) = String::from_utf8(raw) else {
                    continue;
                };
                let text = text.strip_suffix('\r').unwrap_or(&text);
                if !text.is_empty() {
                    lines.push(text.to_owned());
                }
            } else {
                if self.pending.len() + rest.len() > MAX_LINE_BYTES {
                    self.pending.clear();
                    self.discarding = true;
                    break;
                }
                self.pending.extend_from_slice(rest);
                break;
            }
        }
        lines
    }
}

/// What the agent should do with one framed stdout line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedOutput {
    /// Forward the raw framed line to `POST /windows`.
    pub post_windows: bool,
    /// Forward the raw framed line to `POST /menubar`.
    pub post_menubar: bool,
    /// Optional `POST /active-window` body (v2 summary or legacy v1 line).
    pub active_window: Option<String>,
}

/// Acts on the `POST /windows` response status: a `404` (old bridge without
/// the route) or `503` (feed not configured) pauses posting for
/// [`WINDOWS_UNSUPPORTED_BACKOFF`]; every other outcome clears the pause.
#[derive(Debug, Default)]
pub struct WindowsPostGate {
    retry_at: Option<Instant>,
}

impl WindowsPostGate {
    /// Creates an open gate.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True when `POST /windows` may be attempted at `now`.
    pub fn allow(&mut self, now: Instant) -> bool {
        match self.retry_at {
            Some(at) if now < at => false,
            _ => {
                self.retry_at = None;
                true
            }
        }
    }

    /// Records the HTTP status of the last `POST /windows` (`None` for a
    /// success, transport failure or a non-404/503 status such as `409`).
    pub fn record(&mut self, now: Instant, status: Option<u16>) {
        self.retry_at = match status {
            Some(404 | 503) => Some(now + WINDOWS_UNSUPPORTED_BACKOFF),
            _ => None,
        };
    }
}

/// Gate for `POST /menubar`, sharing the `404`/`503` backoff behaviour of
/// [`WindowsPostGate`] so an older bridge gets silent backoff.
pub type MenubarPostGate = WindowsPostGate;

/// Stateful per-line classifier for the helper's stdout stream.
#[derive(Debug, Default)]
pub struct WingeomFeed {
    tracker: SummaryTracker,
}

impl WingeomFeed {
    /// Creates a feed with no remembered helper instance or snapshot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes one framed stdout line and returns the forwarding decision.
    pub fn process(&mut self, line: &str) -> FeedOutput {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return FeedOutput::default();
        };
        let Some(object) = value.as_object() else {
            return FeedOutput::default();
        };
        let Some(version) = object.get("v") else {
            if is_legacy_v1(object) && line.len() <= MAX_ACTIVE_WINDOW_BYTES {
                return FeedOutput {
                    post_windows: false,
                    post_menubar: false,
                    active_window: Some(line.to_owned()),
                };
            }
            return FeedOutput::default();
        };
        if version.as_u64() == Some(1) {
            if object.get("type").and_then(Value::as_str) == Some("menubar")
                && line.len() <= MAX_LINE_BYTES
            {
                return FeedOutput {
                    post_windows: false,
                    post_menubar: true,
                    active_window: None,
                };
            }
            return FeedOutput::default();
        }
        if version.as_u64() != Some(2) {
            return FeedOutput::default();
        }
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return FeedOutput::default();
        };
        if !is_known_type(kind) {
            return FeedOutput::default();
        }
        let Some(inst) = object.get("inst").and_then(Value::as_str) else {
            return FeedOutput::default();
        };
        if inst.is_empty() || inst.len() > 128 || inst.chars().any(char::is_control) {
            return FeedOutput::default();
        }
        let Some(seq) = object.get("seq").and_then(Value::as_u64) else {
            return FeedOutput::default();
        };
        let Some(t) = object.get("t").and_then(Value::as_u64) else {
            return FeedOutput::default();
        };
        let mut output = FeedOutput {
            post_windows: true,
            post_menubar: false,
            active_window: None,
        };
        let updated = match kind {
            "hello" => {
                self.tracker.hello(inst, seq);
                false
            }
            "snap" => self.tracker.snap(inst, seq, t, object),
            "delta" => self.tracker.delta(inst, seq, t, object),
            _ => {
                self.tracker.observe_other(inst, seq);
                false
            }
        };
        if updated {
            output.active_window = self.tracker.summary_json();
        }
        output
    }
}

fn is_known_type(kind: &str) -> bool {
    matches!(
        kind,
        "hello" | "snap" | "delta" | "hb" | "activate" | "launch" | "terminate" | "space"
    )
}

fn is_legacy_v1(object: &Map<String, Value>) -> bool {
    object.get("t").is_some_and(Value::is_number)
        && object.get("sr").is_some_and(Value::is_boolean)
        && object.get("front_pid").is_some_and(Value::is_number)
        && object.get("disp").is_some_and(Value::is_array)
        && object.get("wins").is_some_and(Value::is_array)
}

#[derive(Debug)]
struct TrackerHeader {
    disp: [u32; 2],
    sr: bool,
    front_pid: Option<i32>,
}

#[derive(Debug, Clone)]
struct SummaryWindow {
    id: u32,
    pid: i32,
    layer: i32,
    app: String,
    on_screen: bool,
}

#[derive(Debug, Clone)]
struct TrackerState {
    disp: [u32; 2],
    sr: bool,
    front_pid: Option<i32>,
    t: u64,
    windows: Vec<SummaryWindow>,
}

/// The `POST /active-window` summary fields that matter for change detection
/// (`t` is excluded so an unchanged desktop does not repost every poll).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryKey {
    front_pid: i32,
    name: Option<String>,
    disp: [u32; 2],
    sr: bool,
    wins: Vec<(i32, String)>,
    count: usize,
}

/// Rebuilds the minimal snapshot state needed for the legacy summary from
/// the `snap`/`delta` stream, mirroring the bridge's merge rules.
#[derive(Debug, Default)]
struct SummaryTracker {
    inst: Option<String>,
    last_seq: u64,
    state: Option<TrackerState>,
    last_key: Option<SummaryKey>,
}

impl SummaryTracker {
    fn hello(&mut self, inst: &str, seq: u64) {
        if self.inst.as_deref() == Some(inst) {
            return;
        }
        self.inst = Some(inst.to_owned());
        self.state = None;
        self.last_seq = seq;
        self.last_key = None;
    }

    /// Returns true when `inst` differed from the remembered helper instance
    /// (the summary state and dedup key were reset).
    fn ensure_inst(&mut self, inst: &str, seq: u64) -> bool {
        if self.inst.as_deref() == Some(inst) {
            return false;
        }
        self.hello(inst, seq);
        true
    }

    /// `hb` and event lines do not change the snapshot, but the bridge
    /// advances its sequence watermark on them (a skipped seq is allowed);
    /// mirror that so the next `delta` is expected at `last_seq + 1`.
    /// Lines from an unknown instance or duplicates do not move the state.
    fn observe_other(&mut self, inst: &str, seq: u64) {
        if self.inst.as_deref() != Some(inst) {
            return;
        }
        if seq > self.last_seq {
            self.last_seq = seq;
        }
    }

    fn snap(&mut self, inst: &str, seq: u64, t: u64, object: &Map<String, Value>) -> bool {
        let new_inst = self.ensure_inst(inst, seq);
        if !new_inst && seq <= self.last_seq {
            return false;
        }
        let Some(header) = parse_header(object) else {
            self.state = None;
            return false;
        };
        let Some(items) = object.get("windows").and_then(Value::as_array) else {
            self.state = None;
            return false;
        };
        if items.len() > MAX_WINDOWS {
            self.state = None;
            return false;
        }
        let mut windows = Vec::with_capacity(items.len());
        let mut seen = HashSet::with_capacity(items.len());
        for item in items {
            let Some(window) = parse_summary_window(item) else {
                self.state = None;
                return false;
            };
            if !seen.insert(window.id) {
                self.state = None;
                return false;
            }
            windows.push(window);
        }
        self.state = Some(TrackerState {
            disp: header.disp,
            sr: header.sr,
            front_pid: header.front_pid,
            t,
            windows,
        });
        self.last_seq = seq;
        true
    }

    fn delta(&mut self, inst: &str, seq: u64, t: u64, object: &Map<String, Value>) -> bool {
        let new_inst = self.ensure_inst(inst, seq);
        if new_inst || seq <= self.last_seq {
            return false;
        }
        let Some(mut state) = self.state.take() else {
            self.last_seq = seq;
            return false;
        };
        // A seq gap means a delta was lost: keep waiting for the next snap.
        let applied = seq == self.last_seq + 1 && apply_delta(&mut state, t, object);
        self.last_seq = seq;
        if applied {
            self.state = Some(state);
        }
        applied
    }

    fn summary_json(&mut self) -> Option<String> {
        let state = self.state.as_ref()?;
        let front = state.windows.iter().find(|w| w.layer == 0 && w.on_screen);
        let (front_pid, name) = match front {
            Some(window) => (Some(window.pid), Some(window.app.clone())),
            None => {
                let header = state.front_pid;
                let name = header.and_then(|pid| {
                    state
                        .windows
                        .iter()
                        .find(|w| w.pid == pid)
                        .map(|w| w.app.clone())
                });
                (header, name)
            }
        };
        let mut wins: Vec<(i32, String)> = state
            .windows
            .iter()
            .map(|w| (w.pid, w.app.clone()))
            .collect();
        let count = wins.len();
        let t = state.t;
        let disp = state.disp;
        let sr = state.sr;
        loop {
            let key = SummaryKey {
                front_pid: front_pid.unwrap_or(-1),
                name: name.clone(),
                disp,
                sr,
                wins: wins.clone(),
                count,
            };
            let body = render_summary(t, &key);
            if body.len() <= MAX_ACTIVE_WINDOW_BYTES || wins.is_empty() {
                if self.last_key.as_ref() == Some(&key) {
                    return None;
                }
                self.last_key = Some(key);
                return Some(body);
            }
            let excess = body.len() - MAX_ACTIVE_WINDOW_BYTES;
            let mut dropped = 0;
            let mut dropped_bytes = 0;
            while dropped < wins.len() && dropped_bytes < excess {
                let Some((_, app)) = wins.get(wins.len() - 1 - dropped) else {
                    break;
                };
                dropped_bytes += app.len() + 24;
                dropped += 1;
            }
            let keep = wins.len().saturating_sub(dropped.max(1));
            wins.truncate(keep);
        }
    }
}

fn parse_header(object: &Map<String, Value>) -> Option<TrackerHeader> {
    let disp = object.get("disp")?.as_array()?;
    if disp.len() != 2 {
        return None;
    }
    let w = u32::try_from(disp.first()?.as_u64()?).ok()?;
    let h = u32::try_from(disp.get(1)?.as_u64()?).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    let sr = object.get("sr")?.as_bool()?;
    let front_pid = match object.get("front_pid")? {
        Value::Null => None,
        value => {
            let pid = i32::try_from(value.as_i64()?).ok()?;
            if pid > 0 { Some(pid) } else { None }
        }
    };
    Some(TrackerHeader {
        disp: [w, h],
        sr,
        front_pid,
    })
}

fn parse_summary_window(value: &Value) -> Option<SummaryWindow> {
    let object = value.as_object()?;
    let id = u32::try_from(object.get("id")?.as_u64()?).ok()?;
    if id == 0 {
        return None;
    }
    let pid = i32::try_from(object.get("pid")?.as_i64()?).ok()?;
    let layer = i32::try_from(object.get("layer")?.as_i64()?).ok()?;
    let app = object.get("app")?.as_str()?;
    if app.is_empty() {
        return None;
    }
    let on_screen = object.get("on_screen")?.as_bool()?;
    Some(SummaryWindow {
        id,
        pid,
        layer,
        app: app.to_owned(),
        on_screen,
    })
}

fn parse_id_list(values: &[Value]) -> Option<Vec<u32>> {
    let mut ids = Vec::with_capacity(values.len());
    for value in values {
        let id = u32::try_from(value.as_u64()?).ok()?;
        ids.push(id);
    }
    Some(ids)
}

fn parse_put_list(values: &[Value]) -> Option<Vec<SummaryWindow>> {
    let mut windows = Vec::with_capacity(values.len());
    for value in values {
        windows.push(parse_summary_window(value)?);
    }
    Some(windows)
}

fn apply_delta(state: &mut TrackerState, t: u64, object: &Map<String, Value>) -> bool {
    let Some(header) = parse_header(object) else {
        return false;
    };
    let Some(deleted_values) = object.get("del").and_then(Value::as_array) else {
        return false;
    };
    let Some(put_values) = object.get("put").and_then(Value::as_array) else {
        return false;
    };
    if deleted_values.len() > MAX_WINDOWS || put_values.len() > MAX_WINDOWS {
        return false;
    }
    let Some(deleted) = parse_id_list(deleted_values) else {
        return false;
    };
    let Some(put) = parse_put_list(put_values) else {
        return false;
    };
    let order = match object.get("order") {
        None => None,
        Some(value) => {
            let Some(values) = value.as_array() else {
                return false;
            };
            if values.len() > MAX_WINDOWS {
                return false;
            }
            let Some(ids) = parse_id_list(values) else {
                return false;
            };
            Some(ids)
        }
    };
    // 1) Remove deleted ids.
    state.windows.retain(|window| !deleted.contains(&window.id));
    // 2) Replace known ids in place; collect unknown ids.
    let mut added: Vec<SummaryWindow> = Vec::new();
    for window in put {
        if let Some(existing) = state.windows.iter_mut().find(|w| w.id == window.id) {
            *existing = window;
        } else if added.iter().any(|w| w.id == window.id) {
            return false;
        } else {
            added.push(window);
        }
    }
    // 3) Apply the explicit order (required when new ids arrived).
    if let Some(order) = order {
        let total = state.windows.len() + added.len();
        if total != order.len() || total > MAX_WINDOWS {
            return false;
        }
        let mut combined: Vec<SummaryWindow> = std::mem::take(&mut state.windows);
        combined.extend(added);
        let mut ordered: Vec<SummaryWindow> = Vec::with_capacity(order.len());
        let mut seen = HashSet::with_capacity(order.len());
        for id in order {
            if !seen.insert(id) {
                return false;
            }
            let Some(index) = combined.iter().position(|w| w.id == id) else {
                return false;
            };
            ordered.push(combined.remove(index));
        }
        state.windows = ordered;
    } else if !added.is_empty() {
        return false;
    }
    // 4) Header fields.
    state.disp = header.disp;
    state.sr = header.sr;
    state.front_pid = header.front_pid;
    state.t = t;
    true
}

fn render_summary(t: u64, key: &SummaryKey) -> String {
    let wins: Vec<Value> = key
        .wins
        .iter()
        .map(|(pid, app)| serde_json::json!({ "pid": pid, "app": app }))
        .collect();
    let mut object = Map::new();
    object.insert(String::from("t"), Value::from(t));
    object.insert(String::from("sr"), Value::from(key.sr));
    object.insert(String::from("front_pid"), Value::from(key.front_pid));
    object.insert(String::from("disp"), serde_json::json!(key.disp));
    if let Some(name) = &key.name {
        object.insert(String::from("name"), Value::from(name.as_str()));
    }
    object.insert(String::from("wins"), Value::Array(wins));
    object.insert(
        String::from("count"),
        Value::from(u64::try_from(key.count).unwrap_or(u64::MAX)),
    );
    Value::Object(object).to_string()
}
