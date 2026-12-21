use super::clipboard_sync::{
    HostTypedCapture, PlatformHostClipboard, capture_typed_clipboard, claim_paste,
    confirm_paste_done, guest_typed_clipboard, new_paste_claim_token, post_typed_clipboard,
};
use super::typing::{click_at, press_keys};

/// The `FrontmostClipboardWritten` success payload: the written files,
/// the fingerprint the capture contour will stamp for them, and the
/// send's optional pre-press tablet click (host drops only).
pub(crate) type FrontmostWrittenPayload = (Vec<PathBuf>, String, Option<(u32, u32)>);
use crate::Message;
use iced::Task;
use std::path::PathBuf;

/// Renders a bridge error through a translator cached per locale.
///
/// An unreachable bridge fails every poll; building a fresh
/// [`crate::i18n::Translator`] there would re-parse the whole FTL bundle
/// on each poll just to render the same kind of error. The cache is
/// thread-local because a translator is not `Sync`; the blocking pool
/// reuses its threads across polls, so a failing bridge stops reparsing
/// after the first error on each worker. Bundles are embedded at compile
/// time and a locale's translator is immutable, so entries never go stale.
fn cached_error_text(
    locale: crate::i18n::Locale,
    key: &str,
    error: impl std::fmt::Display,
) -> String {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use crate::i18n::Translator;

    thread_local! {
        static TRANSLATORS: RefCell<HashMap<crate::i18n::Locale, Translator>> =
            RefCell::new(HashMap::new());
    }
    TRANSLATORS.with_borrow_mut(|translators| {
        translators
            .entry(locale)
            .or_insert_with(|| Translator::new(locale))
            .format_error(key, error)
    })
}

/// One authenticated loopback GET against the guest bridge, returning
/// the response body as text. Blocking; call on a worker. `read_key` /
/// `body_key` are the caller's existing ftl failure keys, preserved
/// verbatim per caller.
fn bridge_get_text(
    port: u16,
    token: &str,
    path: &str,
    locale: crate::i18n::Locale,
    read_key: &str,
    body_key: &str,
) -> Result<String, String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}{path}");
    let mut response = agent
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .map_err(|error| {
            // Only a failure needs the bundle: the poll's happy path
            // must not reparse the FTL, and a repeated failure reuses
            // the cached translator.
            cached_error_text(locale, read_key, error)
        })?;
    response
        .body_mut()
        .read_to_string()
        .map_err(|error| cached_error_text(locale, body_key, error))
}

/// One typed host capture on a worker thread.
pub(crate) fn host_typed_capture_task(
    last_sequence: u32,
    policy: reims_core::prelude::ClipboardPolicy,
) -> Task<Message> {
    // A panicked worker must fall back to the *last* sequence, not 0:
    // reporting 0 would look like "sequence unknown" and force a full
    // re-probe (or worse, stamp 0 over a newer sequence) next tick.
    let fallback_sequence = last_sequence;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || capture_typed_clipboard(last_sequence, &policy))
                .await
                .unwrap_or(HostTypedCapture::Unchanged(fallback_sequence))
        },
        Message::HostTypedClipboard,
    )
}

/// Posts one typed capture on a worker thread, stamped with the
/// transfer `method` the capture handler decided (host-drop files
/// post as `drag`, clipboard captures as `copy`).
pub(crate) fn typed_clipboard_post_task(
    port: u16,
    token: String,
    capture: HostTypedCapture,
    method: reims_guest_bridge::ClipboardMethod,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    // The sequence travels with the post result: the caller stamps it
    // only on success, so a failed post re-captures/reposts next tick
    // instead of advancing past content the guest never received. An
    // `Unchanged` capture posts nothing and yields the empty-fingerprint
    // sentinel with its own sequence.
    let sequence = match &capture {
        HostTypedCapture::Files { sequence, .. }
        | HostTypedCapture::Image { sequence, .. }
        | HostTypedCapture::Unchanged(sequence) => *sequence,
    };
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                post_typed_clipboard(port, &token, &capture, method, locale)
                    .map(|fingerprint| (fingerprint, sequence))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::TypedClipboardPosted,
    )
}

/// Reads and applies the typed bridge clipboard on a worker thread: one
/// longpoll (`since=applied_id&wait=5` bridge-side), so the task stays
/// in flight until the guest posts or the wait expires. This is the
/// production wrapper for [`guest_typed_clipboard`]: it hands the worker
/// the real platform clipboard.
pub(crate) fn guest_typed_clipboard_task(
    port: u16,
    token: String,
    root: PathBuf,
    posted_fingerprint: String,
    applied_id: u64,
    policy: reims_core::prelude::ClipboardPolicy,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let delivery = || Some(super::file_delivery::host_files_delivery_target(&root));
                guest_typed_clipboard(
                    port,
                    &token,
                    &root,
                    &delivery,
                    &posted_fingerprint,
                    applied_id,
                    &policy,
                    &PlatformHostClipboard,
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::GuestTypedClipboard,
    )
}

/// Reads the bridge clipboard counters (`GET /clipboard/stats`) on a
/// worker thread, for the dashboard Guest Tools summary.
pub(crate) fn guest_clipboard_stats_task(port: u16, token: String) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
                let url = format!("http://127.0.0.1:{port}/clipboard/stats");
                let mut response = agent
                    .get(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .call()
                    .map_err(|error| format!("clipboard stats request failed: {error}"))?;
                let body = response
                    .body_mut()
                    .read_to_string()
                    .map_err(|error| format!("clipboard stats body failed: {error}"))?;
                serde_json::from_str::<reims_guest_bridge::ClipboardStats>(&body)
                    .map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard stats task failed: {error}")))
        },
        Message::GuestClipboardStats,
    )
}

/// Reads the guest agent's network report through the loopback bridge: its
/// interface addresses and default gateway, as text lines the agent posts.
pub(crate) fn guest_network_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                bridge_get_text(
                    port,
                    &token,
                    "/network",
                    locale,
                    "clip-network-read-failed",
                    "clip-network-body-failed",
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("network task failed: {error}")))
        },
        Message::GuestNetworkRead,
    )
}

/// What the guest agent's last network report proves about the agent
/// running in the guest, judged against the version embedded in this
/// launcher build ([`crate::vm::GUEST_AGENT_EXPECTED_VERSION`]).
///
/// Derived fresh from the stored report on every read — never stored
/// itself — so a successful reinstall clears an `Outdated` badge with the
/// next report that names the expected version, no manual reset anywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuestAgentState {
    /// No report yet (VM stopped, bridge not started, or the agent has
    /// never reported): nothing is proven either way.
    Unknown,
    /// The report names the Rust agent at the expected version.
    Current,
    /// The report names the Rust agent at a different version: the guest
    /// still runs the install from an older launcher build.
    Outdated {
        /// The version the guest reported, trimmed.
        reported: String,
    },
    /// A report exists but does not prove a versioned Rust agent: the
    /// legacy shell agent (`agent_impl` absent or not `rust`), or a Rust
    /// report whose version is missing/empty. The Rust agent emits
    /// `agent_impl=rust` and `agent_version=<crate version>`
    /// unconditionally, so a versionless report can only be a pre-version
    /// build or a malformed one — either way it names no version an
    /// `Outdated` badge could show, and the remedy (reinstall) is the
    /// same. Folding it into `Legacy` keeps `Current` reserved for
    /// positive proof: `agent_impl=rust` **and** a non-empty version
    /// equal to the expected one.
    Legacy,
}

/// Judges the guest agent from its last network report (`name=value`
/// lines): the first `agent_impl`/`agent_version` lines win, keys and
/// values are trimmed, and the version comparison is plain string
/// equality — release versions are the whole contract, no semver range
/// guessing. A blank report counts as no report, matching the
/// `GuestNetworkRead` handler, which never stores an empty one.
#[must_use]
pub(crate) fn guest_agent_state(report: Option<&str>, expected_version: &str) -> GuestAgentState {
    let Some(report) = report.filter(|report| !report.trim().is_empty()) else {
        return GuestAgentState::Unknown;
    };
    let field = |name: &str| {
        report.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim())
        })
    };
    if field("agent_impl") != Some("rust") {
        return GuestAgentState::Legacy;
    }
    match field("agent_version") {
        Some(version) if !version.is_empty() && version == expected_version.trim() => {
            GuestAgentState::Current
        }
        Some(version) if !version.is_empty() => GuestAgentState::Outdated {
            reported: version.to_owned(),
        },
        // `agent_impl=rust` with a missing or empty version: see `Legacy`.
        _ => GuestAgentState::Legacy,
    }
}

/// What the guest agent's last network report proves about its host-DNS
/// proxy daemon: `active` means the daemon answers on 127.0.0.1 in the
/// guest, `stale` means it runs but its binary/config predates the
/// current apply (re-applying `apply-dns.sh` freshens both). Both are
/// `false` for a report that carries neither line (an agent predating
/// host DNS) or no report at all — absence proves nothing either way,
/// exactly like [`guest_agent_state`]'s `Unknown`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct GuestDnsState {
    /// The guest DNS proxy daemon is active (`dns_active=1`).
    pub active: bool,
    /// The daemon runs but is stale (`dns_stale=1`): re-apply to freshen.
    pub stale: bool,
}

/// Parses the `dns_active`/`dns_stale` lines of a network report: the
/// first occurrence of each key wins, keys and values are trimmed, and
/// only the exact value `1` counts as true — anything else (absent,
/// `0`, garbage) is false, so a malformed line can never fake an
/// active daemon.
#[must_use]
pub(crate) fn guest_dns_state(report: Option<&str>) -> GuestDnsState {
    let Some(report) = report.filter(|report| !report.trim().is_empty()) else {
        return GuestDnsState::default();
    };
    let flag = |name: &str| {
        report.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim() == "1")
        })
    };
    GuestDnsState {
        active: flag("dns_active").unwrap_or(false),
        stale: flag("dns_stale").unwrap_or(false),
    }
}

/// The parsed core of the guest agent's active-window report: which
/// app is frontmost in the guest and how many windows it reported.
/// `window_count` is `None` for identity-mode reports (frontmost app
/// name + pid only, no window list), where a count would be a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestActivity {
    /// Name of the frontmost app, when the report resolves one.
    pub frontmost_app: Option<String>,
    /// Number of reported windows, when the report carries a list.
    pub window_count: Option<usize>,
    /// Main display size `(width, height)`, when reported.
    pub display_size: Option<(u64, u64)>,
}

/// Parses one active-window report body into [`GuestActivity`].
///
/// Two agent shapes exist: the full-geometry report
/// (`{"front_pid":P,"disp":[w,h],"wins":[{"pid":P,"app":"…",…}]}`) and
/// the identity report (`{"bundle":"…","name":"…","pid":P}`). The
/// frontmost app is the first window whose pid equals `front_pid`
/// (identity reports fall back to the top-level `name`/`pid`);
/// anything malformed — non-JSON, a non-object, or a window list that
/// is not an array — yields `None` so the caller keeps its previous
/// state instead of acting on a guess.
pub(crate) fn parse_guest_activity(report: &str) -> Option<GuestActivity> {
    let value: serde_json::Value = serde_json::from_str(report).ok()?;
    value.as_object()?;
    let wins = value.get("wins").and_then(serde_json::Value::as_array);
    let front_pid = value
        .get("front_pid")
        .and_then(serde_json::Value::as_i64)
        .or_else(|| value.get("pid").and_then(serde_json::Value::as_i64));
    let frontmost_from_wins = wins.and_then(|wins| {
        let front_pid = front_pid.filter(|pid| *pid >= 0)?;
        wins.iter()
            .find(|window| window.get("pid").and_then(serde_json::Value::as_i64) == Some(front_pid))
    });
    let frontmost_app = frontmost_from_wins
        .and_then(|window| window.get("app"))
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            value
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
    let display_size = value
        .get("disp")
        .and_then(serde_json::Value::as_array)
        .and_then(|disp| match (disp.first(), disp.get(1)) {
            (Some(w), Some(h)) => Some((
                w.as_u64().unwrap_or_default(),
                h.as_u64().unwrap_or_default(),
            )),
            _ => None,
        })
        .filter(|(w, h)| *w > 0 && *h > 0);
    Some(GuestActivity {
        frontmost_app,
        window_count: wins.map(Vec::len),
        display_size,
    })
}

/// Reads the guest agent's active-window report through the loopback
/// bridge: the frontmost app and window list from the wingeom helper,
/// or the identity-only report when no helper runs. A `404` (nothing
/// reported yet) surfaces as `Err` and the handler keeps its previous
/// state, exactly like the network-report read.
pub(crate) fn guest_active_window_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                bridge_get_text(
                    port,
                    &token,
                    "/active-window",
                    locale,
                    "clip-network-read-failed",
                    "clip-network-body-failed",
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("active window task failed: {error}")))
        },
        Message::GuestActiveWindowRead,
    )
}

/// Parses one `GET /input/paste-pending` body for the GUI tick: empty
/// is `Ok(None)` (nothing staged), a bare sequence is `Ok(Some(seq))`
/// (claim it). The bridge's `done:<seq>` completion marker —
/// "already pressed and confirmed, possibly by the CLI" — is
/// deliberately non-numeric, so it lands in the `Err` branch exactly
/// like a malformed body: the `GuestPastePending` handler's
/// `let Ok(Some(seq)) = result else …` early-return treats both the
/// same and never claims a completed paste.
pub(crate) fn parse_guest_paste_pending(
    body: &str,
    locale: crate::i18n::Locale,
) -> Result<Option<u64>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed.parse::<u64>().map(Some).map_err(|error| {
        // Only the malformed body needs the bundle (cached per locale).
        cached_error_text(locale, "clip-network-body-failed", error)
    })
}

/// Asks the bridge whether the guest agent staged a paste waiting for the
/// host to press the paste chord. The agent holds its own request open
/// until the chord is confirmed, so this only reports the sequence.
pub(crate) fn guest_paste_pending_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let body = bridge_get_text(
                    port,
                    &token,
                    "/input/paste-pending",
                    locale,
                    "clip-network-read-failed",
                    "clip-network-body-failed",
                )?;
                parse_guest_paste_pending(&body, locale)
            })
            .await
            .unwrap_or_else(|error| Err(format!("paste pending task failed: {error}")))
        },
        Message::GuestPastePending,
    )
}

/// Outcome of one [`guest_paste_send_task`] run, carrying everything the
/// update handler needs to maintain the retained claim in
/// `BridgeUiState::paste_claim`:
///
/// - `Confirmed`: we held the claim, pressed (unless a retained claim said
///   the chord had already gone out), and the bridge accepted the
///   confirmation.
/// - `StoodDown`: another presser (the CLI) holds the claim for this
///   sequence; the handler drops its retained claim and stops polling
///   this sequence.
/// - `Failed`: transport or QMP failure. `pressed` says whether the
///   chord already went out under `token`; the handler retains exactly
///   that pair so the next poll retries the same phase instead of
///   presenting a different token the server would refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PasteSendResult {
    /// Pressed (or confirmed on a confirm-only retry) and confirmed.
    Confirmed(u64),
    /// Another presser holds the claim for this sequence.
    StoodDown(u64),
    /// The attempt failed after (maybe) claiming; retry with this token.
    Failed {
        /// Sequence of the staged paste.
        seq: u64,
        /// Claim token to retain for the retry.
        token: String,
        /// Whether the chord already went out under `token`.
        pressed: bool,
        /// Human-readable failure text for the log.
        error: String,
    },
}

/// Presses the paste chord in the guest over QMP, then confirms the staged
/// paste to the bridge so the waiting agent can restore its clipboard.
/// Runs on a blocking thread: the QMP socket is synchronous.
///
/// `claim_token`/`pressed` are the retained claim from
/// `BridgeUiState::paste_claim` for `seq`: the same token is re-presented
/// on every retry (the bridge replays a claim idempotently for the
/// holding token), and when `pressed` is set the chord is not pressed
/// again — only the confirmation is retried.
pub(crate) fn guest_paste_send_task(
    keys: Vec<String>,
    socket: std::path::PathBuf,
    port: u16,
    token: String,
    seq: u64,
    claim_token: String,
    pressed: bool,
) -> Task<Message> {
    Task::perform(
        async move {
            let fallback_token = claim_token.clone();
            let fallback_pressed = pressed;
            tokio::task::spawn_blocking(move || {
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(5));
                let mut claim_token = claim_token;
                let mut pressed = pressed;
                let failed =
                    |token: String, pressed: bool, error: String| PasteSendResult::Failed {
                        seq,
                        token,
                        pressed,
                        error,
                    };
                // Bounded claim attempts (2): a 409 on the first attempt
                // either means another presser (the CLI) genuinely holds
                // this sequence, or our retained token no longer matches
                // the server's claim (it timed out server-side and the
                // sequence was restaged). Mint a fresh token and retry
                // once; a second 409 is a genuine stand-down.
                for attempt in 0..2 {
                    match claim_paste(&agent, port, &token, &claim_token, seq) {
                        Ok(true) => {
                            if !pressed {
                                let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
                                let session_key =
                                    crate::qmp::SessionKey::new(Some(socket.clone()), 0);
                                if let Err(error) =
                                    crate::qmp::with_qmp_session(&session_key, |reader| {
                                        press_keys(reader, &refs)
                                    })
                                {
                                    return failed(claim_token, false, error);
                                }
                                pressed = true;
                            }
                            return match confirm_paste_done(&agent, port, &token, &claim_token, seq)
                            {
                                Ok(()) => PasteSendResult::Confirmed(seq),
                                Err(error) => failed(claim_token, pressed, error),
                            };
                        }
                        Ok(false) => {
                            if attempt == 0 {
                                claim_token = new_paste_claim_token();
                                pressed = false;
                                continue;
                            }
                            return PasteSendResult::StoodDown(seq);
                        }
                        Err(error) => return failed(claim_token, pressed, error),
                    }
                }
                PasteSendResult::StoodDown(seq)
            })
            .await
            .unwrap_or_else(|error| PasteSendResult::Failed {
                seq,
                token: fallback_token,
                pressed: fallback_pressed,
                error: format!("paste send task failed: {error}"),
            })
        },
        Message::GuestPasteSent,
    )
}

/// Puts `files` on the host clipboard on a worker thread (the platform
/// write shells out to the clip-tool helper on Linux, so it must never
/// run on the UI thread) and, on success, reports the files together with
/// the fingerprint the capture contour will stamp once it posts them
/// (predicted under the effective policy's `max_files_bytes`, the cap
/// the capture itself enforces). The caller arms its pending frontmost
/// paste from that fingerprint.
/// `pre_click` (an absolute tablet point) rides along untouched: the
/// sends that carry one are host drops, whose press task clicks the drop
/// point before the paste chord (see [`frontmost_paste_press_task`]).
pub(crate) fn frontmost_clipboard_write_task(
    files: Vec<PathBuf>,
    pre_click: Option<(u32, u32)>,
    max_files_bytes: u64,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                if !reims_platform::write_clipboard_files(&files) {
                    return Err(String::from("host clipboard write failed"));
                }
                let fingerprint =
                    super::clipboard_sync::expected_files_fingerprint(&files, max_files_bytes);
                Ok((files, fingerprint, pre_click))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard write task failed: {error}")))
        },
        Message::FrontmostClipboardWritten,
    )
}

/// Presses the paste chord in the guest over QMP directly — no staged
/// paste claim: the clipboard-sync agent applies host files to its
/// pasteboard on its own when the bridge publishes them, it never stages
/// a `/input/paste` request for files, so there is no sequence to claim.
/// Runs on a blocking thread: the QMP socket is synchronous.
///
/// `pre_click`, when armed by a host drop, clicks the absolute tablet
/// point first so the app under the drop point holds focus when the
/// chord lands (same QMP session, immediately before the press).
pub(crate) fn frontmost_paste_press_task(
    keys: Vec<String>,
    socket: std::path::PathBuf,
    pre_click: Option<(u32, u32)>,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                press_frontmost_paste_blocking(keys, socket, pre_click)
            })
            .await
            .unwrap_or_else(|error| Err(format!("frontmost paste task failed: {error}")))
        },
        Message::FrontmostPastePressed,
    )
}

/// The blocking body of [`frontmost_paste_press_task`]: one QMP session
/// that clicks the drop point (when armed) and then presses the paste
/// chord. Split out so tests can drive it against a fake QMP peer without
/// an iced executor.
fn press_frontmost_paste_blocking(
    keys: Vec<String>,
    socket: std::path::PathBuf,
    pre_click: Option<(u32, u32)>,
) -> Result<(), String> {
    let session_key = crate::qmp::SessionKey::new(Some(socket), 0);
    crate::qmp::with_qmp_session(&session_key, |reader| {
        if let Some((x, y)) = pre_click {
            click_at(reader, x, y)?;
        }
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        press_keys(reader, &refs)
    })
}

/// Parses one `GET /host-drop-events` body: a JSON array of drop
/// reports. Empty arrays parse to an empty vec; anything else —
/// non-JSON, a non-array, malformed entries — is an `Err` the handler
/// ignores like the other silent polls (the next tick re-polls; a
/// report the bridge already drained is gone either way).
pub(crate) fn parse_host_drop_events(
    body: &str,
) -> Result<Vec<reims_guest_bridge::DropEvent>, String> {
    serde_json::from_str(body).map_err(|error| error.to_string())
}

/// Drains the bridge's buffered engine drop reports
/// (`GET /host-drop-events`) and parses them. The drain is authorized by
/// the VM's persistent drop token (never the guest bridge token), read in
/// this worker thread. Blocking; call on a worker.
fn drain_host_drop_events(
    port: u16,
    vm_dir: &std::path::Path,
    locale: crate::i18n::Locale,
) -> Result<Vec<reims_guest_bridge::DropEvent>, String> {
    let token = crate::bridge::host_drop_token(vm_dir);
    let body = bridge_get_text(
        port,
        &token,
        "/host-drop-events",
        locale,
        "clip-network-read-failed",
        "clip-network-body-failed",
    )?;
    parse_host_drop_events(&body)
}

/// Drains the bridge's buffered engine drop reports
/// (`GET /host-drop-events`) on a worker thread, for the tick handler
/// to stage and paste into the guest.
pub(crate) fn host_drop_events_task(
    port: u16,
    vm_dir: std::path::PathBuf,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || drain_host_drop_events(port, &vm_dir, locale))
                .await
                .unwrap_or_else(|error| Err(format!("host drop events task failed: {error}")))
        },
        Message::HostDropEvents,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        GuestAgentState, GuestDnsState, cached_error_text, drain_host_drop_events,
        guest_agent_state, guest_dns_state, parse_guest_paste_pending, parse_host_drop_events,
        press_frontmost_paste_blocking,
    };
    use crate::i18n::Locale;

    #[test]
    fn guest_agent_state_without_a_report_is_unknown() {
        assert_eq!(guest_agent_state(None, "0.5.2"), GuestAgentState::Unknown);
        assert_eq!(
            guest_agent_state(Some(""), "0.5.2"),
            GuestAgentState::Unknown
        );
        assert_eq!(
            guest_agent_state(Some("  \n "), "0.5.2"),
            GuestAgentState::Unknown,
            "a blank report is no report (the read handler never stores one)"
        );
    }

    #[test]
    fn guest_agent_state_current_needs_rust_and_the_expected_version() {
        let report = "agent_impl=rust\nagent_version=0.5.2\nen0=10.0.2.15\n";
        assert_eq!(
            guest_agent_state(Some(report), "0.5.2"),
            GuestAgentState::Current
        );
        // Whitespace around keys/values and the expected version is trimmed.
        assert_eq!(
            guest_agent_state(
                Some("agent_impl = rust \nagent_version= 0.5.2 \n"),
                " 0.5.2 "
            ),
            GuestAgentState::Current
        );
    }

    #[test]
    fn guest_agent_state_rust_at_another_version_is_outdated() {
        // The live shape after a launcher update: the guest still runs the
        // 0.5.1 install while this build embeds 0.5.2.
        let report = "agent_impl=rust\nagent_version=0.5.1\nen0=10.0.2.15\n";
        assert_eq!(
            guest_agent_state(Some(report), "0.5.2"),
            GuestAgentState::Outdated {
                reported: String::from("0.5.1")
            }
        );
        // A newer guest version against an older launcher is outdated too:
        // equality is the whole contract, in both directions.
        assert_eq!(
            guest_agent_state(Some("agent_impl=rust\nagent_version=9.9.9\n"), "0.5.2"),
            GuestAgentState::Outdated {
                reported: String::from("9.9.9")
            }
        );
    }

    #[test]
    fn guest_agent_state_without_rust_identity_is_legacy() {
        // The legacy shell agent's report shape: counters and addresses,
        // no implementation identity at all.
        assert_eq!(
            guest_agent_state(Some("en0=10.0.2.15\ngateway=10.0.2.2\n"), "0.5.2"),
            GuestAgentState::Legacy
        );
        assert_eq!(
            guest_agent_state(Some("agent_impl=sh\nagent_version=2026.12.12\n"), "0.5.2"),
            GuestAgentState::Legacy,
            "a matching-looking version under a non-rust identity proves nothing"
        );
        assert_eq!(
            guest_agent_state(Some("agent_impl=Rust\nagent_version=0.5.2\n"), "0.5.2"),
            GuestAgentState::Legacy,
            "the identity tag is exact: only the emitted `rust` counts"
        );
    }

    #[test]
    fn guest_agent_state_rust_with_empty_version_is_legacy_not_current() {
        // A versionless Rust report cannot prove currency, and an empty
        // `Outdated { reported: "" }` would badge a version that does not
        // exist; it folds into Legacy, whose remedy is the same reinstall.
        for report in [
            "agent_impl=rust\n",
            "agent_impl=rust\nagent_version=\n",
            "agent_impl=rust\nagent_version=  \n",
        ] {
            assert_eq!(
                guest_agent_state(Some(report), "0.5.2"),
                GuestAgentState::Legacy,
                "{report:?}"
            );
        }
        // A non-empty but unrecognisable version is a plain mismatch, not
        // legacy: the report names a version, it just is not this build's.
        assert_eq!(
            guest_agent_state(Some("agent_impl=rust\nagent_version=0.5.2x\n"), "0.5.2"),
            GuestAgentState::Outdated {
                reported: String::from("0.5.2x")
            }
        );
    }

    #[test]
    fn guest_agent_state_recomputes_from_the_next_report() {
        // Requirement: after a reinstall the badge clears by itself when
        // the reinstalled agent reports the expected version — the state
        // is a pure function of the latest report, with no reset anywhere.
        let outdated = "agent_impl=rust\nagent_version=0.5.1\n";
        assert_eq!(
            guest_agent_state(Some(outdated), "0.5.2"),
            GuestAgentState::Outdated {
                reported: String::from("0.5.1")
            }
        );
        let reinstalled = "agent_impl=rust\nagent_version=0.5.2\n";
        assert_eq!(
            guest_agent_state(Some(reinstalled), "0.5.2"),
            GuestAgentState::Current
        );
    }

    #[test]
    fn guest_dns_state_reads_active_and_stale_flags() {
        assert_eq!(
            guest_dns_state(Some("dns_active=1\ndns_stale=0\n")),
            GuestDnsState {
                active: true,
                stale: false
            }
        );
        assert_eq!(
            guest_dns_state(Some("dns_active=1\ndns_stale=1\n")),
            GuestDnsState {
                active: true,
                stale: true
            }
        );
        // Whitespace around keys/values is trimmed.
        assert_eq!(
            guest_dns_state(Some("dns_active = 1 \ndns_stale = 1\n")),
            GuestDnsState {
                active: true,
                stale: true
            }
        );
    }

    #[test]
    fn guest_dns_state_defaults_false_without_fields_or_a_report() {
        let off = GuestDnsState::default();
        assert_eq!(guest_dns_state(None), off);
        assert_eq!(guest_dns_state(Some("")), off);
        assert_eq!(guest_dns_state(Some("  \n ")), off);
        // A pre-DNS agent's report carries neither line.
        assert_eq!(
            guest_dns_state(Some(
                "agent_impl=rust\nagent_version=0.5.2\nen0=10.0.2.15\n"
            )),
            off
        );
        // Garbage values are not `1`, so they never fake an active daemon;
        // the first occurrence of a key wins.
        assert_eq!(guest_dns_state(Some("dns_active=yes\ndns_stale=2\n")), off);
        assert_eq!(
            guest_dns_state(Some("dns_active=0\ndns_active=1\n")),
            off,
            "the first dns_active line wins"
        );
    }

    #[test]
    fn host_drop_events_parse_the_drained_array() {
        let events = parse_host_drop_events(
            r#"[{"display_index":1,"norm_x":0.5,"norm_y":0.25,"in_image":true,"paths":["C:/a.txt"]}]"#,
        )
        .expect("valid events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].display_index, 1);
        assert_eq!(events[0].norm_x, 0.5);
        assert_eq!(events[0].paths, ["C:/a.txt"]);
        assert_eq!(parse_host_drop_events("[]").expect("empty"), Vec::new());
        for body in ["not json", "{}", "[{\"display_index\":0}]"] {
            assert!(
                parse_host_drop_events(body).is_err(),
                "{body:?} must not parse as events"
            );
        }
    }

    #[test]
    fn guest_paste_pending_parses_empty_and_sequence() {
        assert_eq!(parse_guest_paste_pending("", Locale::ENGLISH), Ok(None));
        assert_eq!(parse_guest_paste_pending("  \n", Locale::ENGLISH), Ok(None));
        assert_eq!(
            parse_guest_paste_pending("7", Locale::ENGLISH),
            Ok(Some(7)),
            "a staged paste is the only shape the tick may claim"
        );
    }

    #[test]
    fn guest_paste_pending_done_marker_is_not_claimable() {
        // The bridge's `done:<seq>` completion marker (the paste was
        // already pressed and confirmed, e.g. by a CLI waiter racing
        // the tick) must not parse as a sequence: `Err` here is the
        // handler's no-claim branch (`let Ok(Some(seq)) = result else`),
        // keeping the tick from re-claiming a finished paste.
        for body in ["done:7", "done:42", "garbage", "7x"] {
            assert!(
                parse_guest_paste_pending(body, Locale::ENGLISH).is_err(),
                "{body:?} must not yield a claimable sequence"
            );
        }
    }

    /// The happy path of a bridge poll must not build a translator: the
    /// FTL bundle is parsed only when an error actually needs rendering.
    #[test]
    fn a_clean_paste_pending_poll_parses_no_ftl_bundle() {
        // Warm this thread's per-locale cache first: the count below must
        // reflect only the happy path, whatever ran on this thread before.
        assert!(parse_guest_paste_pending("garbage", Locale::ENGLISH).is_err());
        crate::i18n::reset_bundle_parse_count();
        assert_eq!(parse_guest_paste_pending("7", Locale::ENGLISH), Ok(Some(7)));
        assert_eq!(
            crate::i18n::bundle_parse_count(),
            0,
            "no error means no translator construction"
        );
    }

    /// A bridge that keeps failing renders an error every poll: the
    /// translator is cached per locale, so the FTL bundle is parsed once,
    /// not once per poll.
    #[test]
    fn a_repeated_error_reuses_the_cached_translator() {
        let first = cached_error_text(Locale::ENGLISH, "clip-network-body-failed", "boom");
        assert!(first.contains("boom"), "{first}");
        crate::i18n::reset_bundle_parse_count();
        let second = cached_error_text(Locale::ENGLISH, "clip-network-body-failed", "boom");
        assert_eq!(first, second);
        assert_eq!(
            crate::i18n::bundle_parse_count(),
            0,
            "a repeated error must reuse the cached translator"
        );
        // Another locale has its own cached translator, parsed on first use.
        crate::i18n::reset_bundle_parse_count();
        let russian = cached_error_text(Locale::RUSSIAN, "clip-network-body-failed", "boom");
        assert!(russian.contains("boom"), "{russian}");
        let parsed = crate::i18n::bundle_parse_count();
        assert!(parsed > 0, "the first use of a locale parses its bundles");
        crate::i18n::reset_bundle_parse_count();
        let _ = cached_error_text(Locale::RUSSIAN, "clip-network-body-failed", "boom");
        assert_eq!(
            crate::i18n::bundle_parse_count(),
            0,
            "the second use of the locale is cached"
        );
    }

    /// Drives [`press_frontmost_paste_blocking`] against one fake QMP peer
    /// scripted by `respond`, and returns the outcome plus every request
    /// the peer captured.
    fn run_frontmost_press(
        keys: &[&str],
        pre_click: Option<(u32, u32)>,
        mut respond: impl FnMut(&serde_json::Value) -> crate::qmp::FakeAction + Send + 'static,
    ) -> (Result<(), String>, Vec<serde_json::Value>) {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let socket = directory.path().join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            crate::qmp::serve_fake_qmp(stream, |request, _captured| respond(request))
        });
        let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
        let outcome = press_frontmost_paste_blocking(keys, socket, pre_click);
        // Drop the cached session so the fake peer sees EOF and the
        // server thread can return what it captured.
        crate::qmp::invalidate_qmp_session();
        let captured = server.join().expect("fake qmp thread");
        (outcome, captured)
    }

    /// The requests the press itself sent, with the session handshake
    /// filtered out.
    fn press_requests(captured: &[serde_json::Value]) -> Vec<serde_json::Value> {
        captured
            .iter()
            .filter(|request| request["execute"] != "qmp_capabilities")
            .cloned()
            .collect()
    }

    #[test]
    fn frontmost_press_clicks_then_sends_the_paste_chord() {
        let (outcome, captured) =
            run_frontmost_press(&["meta_l", "v"], Some((1234, 5678)), |_request| {
                crate::qmp::FakeAction::AutoReply
            });
        outcome.expect("the press succeeds");
        assert_eq!(
            press_requests(&captured),
            vec![
                serde_json::json!({
                    "execute": "input-send-event",
                    "arguments": { "events": [
                        { "type": "abs", "data": { "axis": "x", "value": 1234 } },
                        { "type": "abs", "data": { "axis": "y", "value": 5678 } },
                    ] },
                }),
                serde_json::json!({
                    "execute": "input-send-event",
                    "arguments": { "events": [
                        { "type": "btn", "data": { "button": "left", "down": true } },
                    ] },
                }),
                serde_json::json!({
                    "execute": "input-send-event",
                    "arguments": { "events": [
                        { "type": "btn", "data": { "button": "left", "down": false } },
                    ] },
                }),
                serde_json::json!({
                    "execute": "send-key",
                    "arguments": {
                        "keys": [
                            { "type": "qcode", "data": "meta_l" },
                            { "type": "qcode", "data": "v" },
                        ],
                        "hold-time": 40,
                    },
                }),
            ],
            "the drop point is clicked (move, press, release) before the chord"
        );
    }

    #[test]
    fn frontmost_press_without_a_drop_point_sends_no_pointer_event() {
        let (outcome, captured) = run_frontmost_press(&["meta_l", "v"], None, |_request| {
            crate::qmp::FakeAction::AutoReply
        });
        outcome.expect("the press succeeds");
        let requests = press_requests(&captured);
        assert_eq!(
            requests,
            vec![serde_json::json!({
                "execute": "send-key",
                "arguments": {
                    "keys": [
                        { "type": "qcode", "data": "meta_l" },
                        { "type": "qcode", "data": "v" },
                    ],
                    "hold-time": 40,
                },
            })],
            "only the paste chord is sent"
        );
    }

    /// A QMP error while clicking the drop point aborts the press: the
    /// chord must not land in whatever window the failed click left
    /// frontmost.
    #[test]
    fn frontmost_press_click_error_aborts_before_the_chord() {
        let (outcome, captured) =
            run_frontmost_press(&["meta_l", "v"], Some((10, 20)), |request| {
                if request["execute"] == "input-send-event" {
                    crate::qmp::FakeAction::Reply(serde_json::json!({
                        "error": { "class": "GenericError", "desc": "no tablet" },
                    }))
                } else {
                    crate::qmp::FakeAction::AutoReply
                }
            });
        let error = outcome.expect_err("the click error surfaces");
        assert!(error.contains("click at (10, 20) failed"), "{error}");
        assert!(error.contains("no tablet"), "{error}");
        assert!(
            captured
                .iter()
                .all(|request| request["execute"] != "send-key"),
            "a failed click must abort before the chord: {captured:?}"
        );
    }

    /// A rejected chord surfaces with the press context: the qcodes in
    /// the error are the ones actually attempted.
    #[test]
    fn frontmost_press_chord_error_keeps_its_context() {
        let (outcome, _captured) = run_frontmost_press(&["meta_l", "v"], None, |request| {
            if request["execute"] == "send-key" {
                crate::qmp::FakeAction::Reply(serde_json::json!({
                    "error": { "class": "GenericError", "desc": "no keyboard" },
                }))
            } else {
                crate::qmp::FakeAction::AutoReply
            }
        });
        let error = outcome.expect_err("the chord error surfaces");
        assert!(error.starts_with("send-key meta_l+v failed:"), "{error}");
        assert!(error.contains("no keyboard"), "{error}");
    }

    /// A peer that vanishes on the chord read surfaces the same press
    /// context instead of hanging or swallowing the failure.
    #[test]
    fn frontmost_press_chord_disconnect_keeps_its_context() {
        let (outcome, _captured) = run_frontmost_press(&["meta_l", "v"], None, |request| {
            if request["execute"] == "send-key" {
                crate::qmp::FakeAction::DropWithoutReply
            } else {
                crate::qmp::FakeAction::AutoReply
            }
        });
        let error = outcome.expect_err("the dropped connection surfaces");
        assert!(error.starts_with("send-key meta_l+v failed:"), "{error}");
    }

    // Cross-module seams for the host-drop pipeline test in
    // `actions::update::tests`: `tasks` is a private module, so tests
    // outside it reach these helpers as methods on the studio (inherent
    // impls resolve without naming the module).
    impl crate::Studio {
        /// Presses what the reducer armed on the pending send: its drop
        /// point plus the paste chord `keys`, over a fake QMP peer.
        /// Returns only the press's own requests (the session handshake
        /// is filtered out).
        pub(crate) fn press_pending_frontmost_for_test(
            &self,
            keys: &[&str],
            respond: impl FnMut(&serde_json::Value) -> crate::qmp::FakeAction + Send + 'static,
        ) -> (Result<(), String>, Vec<serde_json::Value>) {
            let pre_click = self
                .bridge
                .frontmost_paste
                .as_ref()
                .and_then(|pending| pending.pre_click);
            let (outcome, captured) = run_frontmost_press(keys, pre_click, respond);
            let requests = captured
                .into_iter()
                .filter(|request| request["execute"] != "qmp_capabilities")
                .collect();
            (outcome, requests)
        }

        /// Drains the bridge's buffered drop reports through
        /// [`drain_host_drop_events`] on a worker.
        pub(crate) async fn drain_host_drop_events_for_test(
            &self,
            port: u16,
            vm_dir: std::path::PathBuf,
        ) -> Result<Vec<reims_guest_bridge::DropEvent>, String> {
            let locale = self.locale.active;
            tokio::task::spawn_blocking(move || drain_host_drop_events(port, &vm_dir, locale))
                .await
                .unwrap_or_else(|error| Err(format!("host drop events task failed: {error}")))
        }
    }
}
