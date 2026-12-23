use tokio::net::TcpStream;

use reims_core::contracts::has_png_signature;

use reims_core::contracts::ClipboardPolicy;

use super::clipboard_support::{
    admit_or_refuse, base64_len_exceeds, count_policy_error, parse_paste_claim, policy_snapshot,
    read_capped, wait_for_paste_done,
};
use crate::http::{base64_decode_strict, header_value, respond, respond_extra};
use crate::{
    BridgeError, ClipOrigin, ClipboardKind, ClipboardMeta, ClipboardMethod, ClipboardPayload,
    State, cap_to_usize, is_valid_clipboard_name, parse_seen_id, portal_upload_dir,
};

use std::borrow::Cow;
use std::sync::Arc;

/// One file entry of a `POST /clipboard.json` files payload. Fields
/// borrow from the request body when JSON leaves them unescaped (the
/// normal base64 case) and fall back to owned only for escaped strings,
/// so parsing never duplicates the whole base64 body.
#[derive(serde::Deserialize)]
struct ClipboardFilePost<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
    #[serde(borrow)]
    data_base64: Cow<'a, str>,
}

/// Body of `POST /clipboard.json`; fields other than `kind` are required
/// only for the matching kind and are validated by the handler. Generic
/// over the kind representation so the handler can re-parse with a plain
/// `String` kind to tell an unknown kind string apart from malformed
/// JSON (see the `POST /clipboard.json` handler). The payload strings
/// borrow from the body (`Cow` keeps escaped strings working), so the
/// parse itself holds nothing but the envelope and the file-name vector.
#[derive(serde::Deserialize)]
struct ClipboardPost<'a, K> {
    kind: K,
    #[serde(default, borrow)]
    text: Option<Cow<'a, str>>,
    #[serde(default)]
    files: Option<Vec<ClipboardFilePost<'a>>>,
    #[serde(default, borrow)]
    png_base64: Option<Cow<'a, str>>,
    /// How the payload reached the host clipboard (`drag` for a host
    /// drop onto the guest window, `copy` for a clipboard capture):
    /// additive display metadata the guest overlay renders as a
    /// method chip. Absent from older posters and ignored (`None`)
    /// when unrecognized — the payload itself is never refused over
    /// its method spelling.
    #[serde(default, borrow)]
    method: Option<Cow<'a, str>>,
}

/// The `X-Clip-Policy` header value for one answer: the policy fields plus
/// this bridge instance's session epoch, an additive key older agents
/// ignore. Payload ids restart at 1 with every bridge session, so the
/// epoch is what lets the guest agent tell a new session's id 1 from the
/// previous session's id 1 and clear its id-keyed echo markers.
fn policy_header(state: &State, policy: &ClipboardPolicy) -> String {
    format!("{};epoch={}", policy.header_value(), state.session_epoch)
}

/// `503` for a disabled clipboard policy, with `Retry-After: 5` so
/// pollers back off instead of hammering, plus the policy header the
/// agent caches (`enabled=0;…`).
async fn respond_clipboard_disabled(
    stream: &mut TcpStream,
    state: &State,
    policy: &ClipboardPolicy,
) -> Result<(), BridgeError> {
    count_policy_error(state).await;
    let header = policy_header(state, policy);
    respond_extra(
        stream,
        "503 Service Unavailable",
        "text/plain",
        b"clipboard disabled",
        &[("Retry-After", "5"), ("X-Clip-Policy", &header)],
    )
    .await
}

/// The policy gate every clipboard handler runs first: disabled answers
/// `503`. When enabled, observing the slot revokes a payload whose kind
/// has been switched off entirely (see `ClipboardState::revoke_if_forbidden`).
/// Returns the policy snapshot, or `None` when the `503` already went out.
/// The returned `Err` is a transport failure while answering.
pub(super) async fn ensure_enabled(
    stream: &mut TcpStream,
    state: &State,
) -> Result<Option<ClipboardPolicy>, BridgeError> {
    let policy = policy_snapshot(state);
    if !policy.enabled {
        respond_clipboard_disabled(stream, state, &policy).await?;
        return Ok(None);
    }
    state.clipboard.lock().await.revoke_if_forbidden(&policy);
    Ok(Some(policy))
}

/// The write gate for one clipboard POST of `kind`.
///
/// Origin is the `X-Reims-Origin: host` header the launcher stamps on its
/// posts (the older launcher-only `X-Reims-Clip-Origin` still classifies
/// as host); its absence means the guest agent. That header is a
/// classification, not authentication — a guest could forge it — so it
/// is only ever used together with the bearer token every request
/// already carries, and the authoritative gates remain the launcher's
/// own capture/apply checks. Host-origin writes must satisfy the
/// host-to-guest direction, agent writes the guest-to-host one; the
/// kind's sync toggle applies either way. Forbidden writes answer
/// `403` (disabled answers `503`, checked first).
async fn ensure_write_allowed(
    stream: &mut TcpStream,
    state: &State,
    request_header: &str,
    kind: ClipboardKind,
) -> Result<Option<(ClipboardPolicy, ClipOrigin)>, BridgeError> {
    // The master gate is `ensure_enabled`'s: one policy snapshot, the
    // disabled `503` (with its error counter) and the revoke of a
    // kind switched off entirely all come from there.
    let Some(policy) = ensure_enabled(stream, state).await? else {
        return Ok(None);
    };
    let origin = ClipOrigin::from_headers(request_header);
    if !admit_or_refuse(stream, state, origin, parse_seen_id(request_header)).await? {
        return Ok(None);
    }
    let allowed = if origin.is_host() {
        policy.allows_host_to_guest(kind.core_kind())
    } else {
        policy.allows_guest_to_host(kind.core_kind())
    };
    if !allowed {
        count_policy_error(state).await;
        respond(
            stream,
            "403 Forbidden",
            "text/plain",
            b"clipboard kind not allowed",
        )
        .await?;
        return Ok(None);
    }
    Ok(Some((policy, origin)))
}

/// Parses a longpoll query (`since=<id>&wait=<secs>`) for the meta/json
/// GETs. Unknown keys and unparseable numbers are invalid (`400`
/// territory); `wait` clamps to the 0..=5 range instead of failing.
/// Absent keys default to `since=0, wait=0` (never wait: a `200` for a
/// set slot, a `304` for the never-set slot — see
/// [`handle_clipboard_meta_like`]).
fn parse_longpoll_query(query: &str) -> Option<(u64, u64)> {
    let mut since = 0u64;
    let mut wait = 0u64;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=')?;
        match key {
            "since" => since = value.parse().ok()?,
            "wait" => wait = value.parse::<u64>().ok()?.min(5),
            _ => return None,
        }
    }
    Some((since, wait))
}

/// Counts a policy refusal answered outside [`ensure_enabled`] /
/// [`ensure_write_allowed`] (the longpoll wake into a disabled policy).
async fn count_accepted_post(state: &State, host_origin: bool, kind: ClipboardKind) {
    state
        .clipboard_stats
        .lock()
        .await
        .inc_post(host_origin, kind);
}

pub(super) async fn handle_clipboard_get(
    stream: &mut TcpStream,
    state: &State,
) -> Result<(), BridgeError> {
    if ensure_enabled(stream, state).await?.is_none() {
        return Ok(());
    }
    // Legacy plaintext mirror: text payloads read as their text,
    // files/image payloads read as an empty body. The bytes are shared
    // behind an Arc, so the clone under the lock is O(1) and the
    // response is written outside it.
    let text = {
        let clipboard = state.clipboard.lock().await;
        match clipboard.payload() {
            ClipboardPayload::Text { text, .. } => Arc::clone(text),
            ClipboardPayload::Files { .. } | ClipboardPayload::Image { .. } => Arc::from(""),
        }
    };
    respond(
        stream,
        "200 OK",
        "text/plain; charset=utf-8",
        text.as_bytes(),
    )
    .await
}

pub(super) async fn handle_clipboard_post(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
    request_header: &str,
) -> Result<(), BridgeError> {
    let Some((policy, origin)) =
        ensure_write_allowed(stream, state, request_header, ClipboardKind::Text).await?
    else {
        return Ok(());
    };
    if body.len() > cap_to_usize(policy.limits.max_text_bytes) {
        return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
    }
    let text = String::from_utf8_lossy(body).into_owned();
    // The legacy text endpoint has no JSON field, so the studio
    // stamps its method in this header (host clipboard captures are
    // `copy`); a guest legacy post carries none and reads as `None`.
    let method =
        header_value(request_header, "x-reims-clip-method").and_then(ClipboardMethod::from_wire);
    state
        .clipboard
        .lock()
        .await
        .set_text_with_method(text, method, origin);
    count_accepted_post(state, origin.is_host(), ClipboardKind::Text).await;
    respond(stream, "204 No Content", "text/plain", b"").await
}

/// Shared `GET /clipboard/meta` / `GET /clipboard.json` serving, with the
/// longpoll form when a query is present (`?since=<id>&wait=<0..=5>`).
/// Without a query this is the immediate read the endpoints always had.
/// With one, "unchanged" waits up to `wait` seconds on the payload
/// watch and then answers `304`; anything else answers `200` at once.
/// Unchanged covers three cases:
///
/// | slot            | `since`     | result            |
/// |-----------------|-------------|-------------------|
/// | never-set (id 0)| any         | wait, then `304`  |
/// | set, id = since | (== id)     | wait, then `304`  |
/// | set, id ≠ since | 0, stale >0 | `200` at once     |
///
/// The never-set slot must NOT take the `since=0` immediate path it
/// used to: that answered `200` with the empty id-0 payload instantly,
/// so a poller starting at `since=0` (the guest agent, the host sync
/// loop) spun re-applying nothing at full speed until the
/// first real post. A stale `since` above the current id (the poller's
/// counter surviving a bridge restart, which resets ids to 0) waits
/// the same way until the first post lands in this incarnation — the
/// watch firing during the wait is what then guarantees a `200` even
/// when the first new id collides with the stale `since`. Waking into
/// a policy that was disabled mid-wait re-checks and answers `503`.
/// Reads are never direction- or kind-gated beyond the master switch —
/// the payload the slot holds is what the caller gets when enabled.
async fn handle_clipboard_meta_like(
    stream: &mut TcpStream,
    state: &State,
    query: Option<&str>,
    content_type: &'static str,
    make_body: fn(&ClipboardMeta) -> String,
) -> Result<(), BridgeError> {
    let Some(policy) = ensure_enabled(stream, state).await? else {
        return Ok(());
    };
    async fn respond_body(
        stream: &mut TcpStream,
        state: &State,
        policy: ClipboardPolicy,
        content_type: &'static str,
        make_body: fn(&ClipboardMeta) -> String,
    ) -> Result<(), BridgeError> {
        // Cloning the payload out of the lock shares the byte buffers
        // (Arc) and copies only the small file-name list; serializing
        // runs outside the critical section.
        let payload = state.clipboard.lock().await.payload().clone();
        let body = make_body(&payload.meta());
        let header = policy_header(state, &policy);
        respond_extra(
            stream,
            "200 OK",
            content_type,
            body.as_bytes(),
            &[("X-Clip-Policy", &header)],
        )
        .await
    }
    let Some(query) = query else {
        return respond_body(stream, state, policy, content_type, make_body).await;
    };
    let Some((since, wait_secs)) = parse_longpoll_query(query) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad query").await;
    };
    // No `since == 0` shortcut: on a never-set slot that used to answer
    // the empty id-0 payload instantly and spin pollers (S8c). `since=0`
    // on a SET slot still answers at once via the id comparison below
    // (every set id is ≥ 1), so the shortcut bought nothing.
    // Subscribe BEFORE the id check below, so a change landing between
    // the check and the wait is observed by the receiver, never missed.
    let mut changed = state.clipboard.lock().await.subscribe_changed();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
    // Set when the watch fires during THIS wait. A post-restart id
    // collision (stale `since` equal to the first new id) reads as
    // "already seen" in a pure id comparison, but a change observed
    // by this very waiter is unambiguously new and must deliver.
    let mut changed_during_wait = false;
    loop {
        let policy = policy_snapshot(state);
        if !policy.enabled {
            return respond_clipboard_disabled(stream, state, &policy).await;
        }
        let (current_id, initial_empty) = {
            let mut clipboard = state.clipboard.lock().await;
            clipboard.revoke_if_forbidden(&policy);
            let payload = clipboard.payload();
            (payload.id(), payload.is_initial_empty())
        };
        // Unchanged = the never-set slot (for `since=0` it IS the
        // current id; for `since>0` the counter is stale across a
        // bridge restart and stays "unchanged" until the first post
        // in this incarnation), or the same id with no change this
        // wait observed.
        let unchanged = initial_empty || (current_id == since && !changed_during_wait);
        if !unchanged {
            return respond_body(stream, state, policy, content_type, make_body).await;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let header = policy_header(state, &policy);
            return respond_extra(
                stream,
                "304 Not Modified",
                "text/plain",
                b"",
                &[("X-Clip-Policy", &header)],
            )
            .await;
        }
        // Wait on the payload watch, in short slices so a policy
        // disabled mid-wait is re-checked promptly instead of only at
        // the deadline.
        let slice = remaining.min(std::time::Duration::from_millis(200));
        tokio::select! {
            changed = changed.changed() => {
                // `Err` means every sender dropped, which cannot happen
                // while the state lives; either way, loop and re-check.
                // Only an `Ok` marks a change this wait observed (see
                // `changed_during_wait`).
                if changed.is_ok() {
                    changed_during_wait = true;
                }
            }
            () = tokio::time::sleep(slice) => {}
        }
    }
}

pub(super) async fn handle_clipboard_json_get(
    stream: &mut TcpStream,
    state: &State,
    query: Option<&str>,
) -> Result<(), BridgeError> {
    handle_clipboard_meta_like(
        stream,
        state,
        query,
        "application/json",
        ClipboardMeta::to_json,
    )
    .await
}

pub(super) async fn handle_clipboard_json_post(
    stream: &mut TcpStream,
    state: &State,
    body: Vec<u8>,
    request_header: &str,
) -> Result<(), BridgeError> {
    // Disabled answers 503 before any parsing; the per-kind write gate
    // runs below once the kind is known.
    if ensure_enabled(stream, state).await?.is_none() {
        return Ok(());
    }
    // The typed parse rejects unknown kind strings outright. Re-
    // parsing with a plain `String` kind separates that case from
    // malformed JSON and field type errors: the string-kind parse
    // succeeds exactly when the body is otherwise well-formed
    // (every field except `kind` has the same type in both
    // shapes), so an unknown kind keeps its pre-enum
    // `400 unknown kind` response while everything else stays
    // `400 bad json`, byte for byte.
    let post = match serde_json::from_slice::<ClipboardPost<ClipboardKind>>(&body) {
        Ok(post) => post,
        Err(_) if serde_json::from_slice::<ClipboardPost<String>>(&body).is_ok() => {
            return respond(stream, "400 Bad Request", "text/plain", b"unknown kind").await;
        }
        Err(_) => {
            return respond(stream, "400 Bad Request", "text/plain", b"bad json").await;
        }
    };
    let kind = post.kind;
    let Some((policy, origin)) = ensure_write_allowed(stream, state, request_header, kind).await?
    else {
        return Ok(());
    };
    // The poster-named method rides every kind: a known spelling
    // (with the `drop` alias normalized to `drag`) is kept on the
    // payload for the meta endpoints, anything else reads as absent.
    let method = post.method.as_deref().and_then(ClipboardMethod::from_wire);
    // Per-kind decoded caps from this request's policy snapshot (the
    // defaults at a default policy — see the `MAX_CLIPBOARD_*` consts).
    let text_cap = cap_to_usize(policy.limits.max_text_bytes);
    let files_cap = cap_to_usize(policy.limits.max_files_bytes);
    let image_cap = cap_to_usize(policy.limits.max_image_bytes);
    match kind {
        ClipboardKind::Text => {
            let Some(text) = post.text.as_deref() else {
                return respond(stream, "400 Bad Request", "text/plain", b"missing text").await;
            };
            if text.len() > text_cap {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            // One copy into the payload (serde used to copy the same way),
            // then release the whole request body before storing.
            let text: Arc<str> = Arc::from(text);
            drop(post);
            drop(body);
            state
                .clipboard
                .lock()
                .await
                .set_text_with_method(text, method, origin);
        }
        ClipboardKind::Files => {
            let Some(files) = post.files.as_deref() else {
                return respond(stream, "400 Bad Request", "text/plain", b"missing files").await;
            };
            if files.is_empty() {
                return respond(stream, "400 Bad Request", "text/plain", b"no files").await;
            }
            let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len());
            let mut seen_names = std::collections::HashSet::with_capacity(files.len());
            let mut total: usize = 0;
            for file in files {
                if !is_valid_clipboard_name(&file.name) {
                    return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
                }
                // A set lookup, not a scan of every earlier entry: the body
                // cap allows a huge list, and the scan made it quadratic.
                if !seen_names.insert(file.name.as_ref()) {
                    return respond(stream, "400 Bad Request", "text/plain", b"duplicate name")
                        .await;
                }
                if base64_len_exceeds(file.data_base64.len(), files_cap - total) {
                    return respond(stream, "413 Payload Too Large", "text/plain", b"too large")
                        .await;
                }
                let Some(bytes) = base64_decode_strict(&file.data_base64) else {
                    return respond(stream, "400 Bad Request", "text/plain", b"bad base64").await;
                };
                total = total.saturating_add(bytes.len());
                if total > files_cap {
                    return respond(stream, "413 Payload Too Large", "text/plain", b"too large")
                        .await;
                }
                entries.push((file.name.to_string(), bytes));
            }
            // The set borrows from `post`; end that borrow before the body
            // is released.
            drop(seen_names);
            drop(post);
            drop(body);
            // Only after the body is gone are the decoded buffers wrapped:
            // the Arc conversion is the one remaining copy, and it must
            // not overlap the still-live base64 request body.
            let entries: Vec<(String, Arc<[u8]>)> = entries
                .into_iter()
                .map(|(name, bytes)| (name, Arc::from(bytes)))
                .collect();
            state
                .clipboard
                .lock()
                .await
                .set_files_with_method(entries, method, origin);
        }
        ClipboardKind::Image => {
            let Some(png_base64) = post.png_base64.as_deref() else {
                return respond(stream, "400 Bad Request", "text/plain", b"missing image").await;
            };
            if base64_len_exceeds(png_base64.len(), image_cap) {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            let Some(png) = base64_decode_strict(png_base64) else {
                return respond(stream, "400 Bad Request", "text/plain", b"bad base64").await;
            };
            if png.len() > image_cap {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            if !has_png_signature(&png) {
                return respond(stream, "400 Bad Request", "text/plain", b"not a png").await;
            }
            drop(post);
            drop(body);
            let png: Arc<[u8]> = Arc::from(png);
            state
                .clipboard
                .lock()
                .await
                .set_image_with_method(png, method, origin);
        }
    }
    count_accepted_post(state, origin.is_host(), kind).await;
    respond(stream, "204 No Content", "text/plain", b"").await
}

pub(super) async fn handle_clipboard_meta(
    stream: &mut TcpStream,
    state: &State,
    query: Option<&str>,
) -> Result<(), BridgeError> {
    handle_clipboard_meta_like(
        stream,
        state,
        query,
        "text/plain; charset=utf-8",
        ClipboardMeta::to_lines,
    )
    .await
}

/// `GET /clipboard/stats`: the traffic counters as JSON. Token-gated like
/// every clipboard route, but never policy-gated — the dashboard reads
/// it precisely while watching a disabled policy refuse traffic.
pub(super) async fn handle_clipboard_stats(
    stream: &mut TcpStream,
    state: &State,
) -> Result<(), BridgeError> {
    let stats = *state.clipboard_stats.lock().await;
    let body = serde_json::to_string(&stats).unwrap_or_default();
    respond(stream, "200 OK", "application/json", body.as_bytes()).await
}

pub(super) async fn handle_paste(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    // The agent staged a pasteboard item and is ready for the host
    // to press the paste chord. Hold this connection until the
    // launcher confirms (or the wait expires): the agent must not
    // restore its saved clipboard before the keystroke lands.
    let seq: u64 = match String::from_utf8_lossy(body).trim().parse() {
        Ok(seq) if seq > 0 => seq,
        _ => {
            return respond(stream, "400 Bad Request", "text/plain", b"bad seq").await;
        }
    };
    let conflict = {
        let mut paste = state.paste.lock().await;
        if paste.pending.is_some() && paste.pending != Some(seq) {
            true
        } else {
            paste.pending = Some(seq);
            paste.claimed = None;
            // A fresh staging supersedes the previous completion: neither
            // the confirm-retry match nor the `done:<seq>` marker may
            // survive into the new paste's lifetime, or a recycled
            // sequence would be confirmed instantly without a press.
            paste.done = None;
            false
        }
    };
    if conflict {
        return respond(
            stream,
            "409 Conflict",
            "text/plain",
            b"another paste is pending",
        )
        .await;
    }
    let waited = wait_for_paste_done(state, seq).await;
    if waited {
        respond(stream, "200 OK", "text/plain", b"done").await
    } else {
        {
            let mut paste = state.paste.lock().await;
            if paste.pending == Some(seq) {
                paste.pending = None;
                paste.claimed = None;
            }
        }
        respond(
            stream,
            "504 Gateway Timeout",
            "text/plain",
            b"paste not sent",
        )
        .await
    }
}

pub(super) async fn handle_paste_pending(
    stream: &mut TcpStream,
    state: &State,
) -> Result<(), BridgeError> {
    // Body grammar (the two host-side pollers split on it):
    // - `<seq>` — a paste is staged and waiting for a presser to claim
    //   it. The GUI tick parses this as `u64` and claims.
    // - `done:<seq>` — nothing is pending and the most recent staged
    //   paste (`PasteDone::announced`, cleared by every new staging and
    //   every newly queued `/input/type`) was already pressed and
    //   confirmed.
    //   This is deliberately non-numeric: the GUI tick's `u64` parse
    //   fails into its no-claim branch, while a CLI waiter that started
    //   polling after its own `/input/type` POST reads it as the other
    //   presser's success — including when the whole press+confirm
    //   landed between two of its polls and it never saw the paste
    //   pending at all.
    // - empty — nothing pending and no completion on record.
    let paste = state.paste.lock().await;
    let body = match paste.pending {
        Some(seq) => seq.to_string(),
        None => paste
            .done
            .as_ref()
            .filter(|done| done.announced)
            .map_or_else(String::new, |done| format!("done:{}", done.seq)),
    };
    respond(
        stream,
        "200 OK",
        "text/plain; charset=utf-8",
        body.as_bytes(),
    )
    .await
}

pub(super) async fn handle_paste_claim(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    // Exactly one host-side presser acts on a staged paste: the
    // first claimer wins and later claimers stand down. The claim
    // is bound to the presser's opaque token (`<seq>:<token>`):
    // retrying with the same `(seq, token)` is idempotent, but a
    // different token for the same seq is refused — seq alone
    // never proved the caller was the one that claimed.
    let Some((seq, claim_token)) = parse_paste_claim(body) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad seq").await;
    };
    let claimable = {
        let mut paste = state.paste.lock().await;
        let mine = (seq, claim_token.clone());
        if paste.pending == Some(seq)
            && (paste.claimed.is_none() || paste.claimed.as_ref() == Some(&mine))
        {
            paste.claimed = Some(mine);
            true
        } else {
            false
        }
    };
    if claimable {
        respond(stream, "204 No Content", "text/plain", b"").await
    } else {
        respond(stream, "409 Conflict", "text/plain", b"not claimable").await
    }
}

pub(super) async fn handle_paste_done(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    // Only the presser whose `(seq, token)` holds the claim may
    // confirm it; the same pair retrying after the confirmation
    // is idempotent, any other token is refused.
    let Some((seq, claim_token)) = parse_paste_claim(body) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad seq").await;
    };
    enum DoneDecision {
        Done,
        TokenMismatch,
        NotPending,
    }
    let decision = {
        let mut paste = state.paste.lock().await;
        let mine = (seq, claim_token.clone());
        if paste.pending == Some(seq) && paste.claimed.as_ref() == Some(&mine) {
            paste.pending = None;
            paste.claimed = None;
            paste.done = Some(crate::PasteDone {
                seq,
                token: claim_token,
                announced: true,
            });
            DoneDecision::Done
        } else if let Some(done) = paste.done.as_mut().filter(|done| done.seq == seq) {
            if done.token == claim_token {
                done.announced = true;
                DoneDecision::Done
            } else {
                DoneDecision::TokenMismatch
            }
        } else if paste.pending == Some(seq) {
            DoneDecision::TokenMismatch
        } else {
            DoneDecision::NotPending
        }
    };
    match decision {
        DoneDecision::Done => respond(stream, "204 No Content", "text/plain", b"").await,
        DoneDecision::TokenMismatch => {
            respond(stream, "409 Conflict", "text/plain", b"token mismatch").await
        }
        DoneDecision::NotPending => {
            respond(stream, "404 Not Found", "text/plain", b"not pending").await
        }
    }
}

pub(super) async fn handle_clipboard_image_get(
    stream: &mut TcpStream,
    state: &State,
) -> Result<(), BridgeError> {
    if ensure_enabled(stream, state).await?.is_none() {
        return Ok(());
    }
    let png = {
        let clipboard = state.clipboard.lock().await;
        match clipboard.payload() {
            ClipboardPayload::Image { png, .. } => Some(Arc::clone(png)),
            _ => None,
        }
    };
    match png {
        Some(png) => respond(stream, "200 OK", "image/png", png.as_ref()).await,
        None => respond(stream, "404 Not Found", "text/plain", b"not found").await,
    }
}

pub(super) async fn handle_clipboard_image_post(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
    request_header: &str,
) -> Result<(), BridgeError> {
    let Some((policy, origin)) =
        ensure_write_allowed(stream, state, request_header, ClipboardKind::Image).await?
    else {
        return Ok(());
    };
    if body.len() > cap_to_usize(policy.limits.max_image_bytes) {
        return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
    }
    if !has_png_signature(body) {
        return respond(stream, "400 Bad Request", "text/plain", b"not a png").await;
    }
    state.clipboard.lock().await.set_image(body, origin);
    count_accepted_post(state, origin.is_host(), ClipboardKind::Image).await;
    respond(stream, "204 No Content", "text/plain", b"").await
}

/// Handles `POST /clipboard/from-files`: text lines `id=<n>` then
/// `name=<clipboard-name>` (a bare `<n>` first line and bare names are
/// also accepted), reading every named file from the share directory
/// into a files payload honoring the same caps as the JSON endpoint.
/// The payload id is always assigned here (monotonic); the request's
/// `id=` line is ignored *for payload-id assignment* (wire
/// compatibility with older agents) but now keys the portal staging
/// dir: a name found under `.portal-uploads/<id>/` is read from there
/// in preference to the flat share root (per file, so older agents
/// uploading flat still register), and the staging dir is removed
/// once the payload registers — the bytes live in the payload from
/// then on, downloadable by payload id via `/clipboard/bytes/...`.
/// The assigned id is returned as the 200 response body so newer
/// agents can record exactly the id the host will apply (an older
/// agent ignores the body — 200 with a body is success to it — and
/// records its own counter instead, at worst re-downloading its own
/// files once). Request shapes are unchanged.
pub(super) async fn handle_clipboard_from_files(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
    request_header: &str,
) -> Result<(), BridgeError> {
    let Some((policy, origin)) =
        ensure_write_allowed(stream, state, request_header, ClipboardKind::Files).await?
    else {
        return Ok(());
    };
    let Ok(text) = std::str::from_utf8(body) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad body").await;
    };
    let mut requested_id: Option<u64> = None;
    let mut method: Option<ClipboardMethod> = None;
    let mut names: Vec<String> = Vec::new();
    let mut first_line = true;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let was_first = first_line;
        first_line = false;
        if let Some(value) = line.strip_prefix("id=") {
            if requested_id.is_some() {
                return respond(stream, "400 Bad Request", "text/plain", b"duplicate id").await;
            }
            match value.trim().parse::<u64>() {
                Ok(id) if id > 0 => requested_id = Some(id),
                _ => {
                    return respond(stream, "400 Bad Request", "text/plain", b"bad id").await;
                }
            }
        } else if was_first && requested_id.is_none() && line.parse::<u64>().is_ok() {
            // Bare first-line form: just the id.
            match line.parse::<u64>() {
                Ok(id) if id > 0 => requested_id = Some(id),
                _ => {
                    return respond(stream, "400 Bad Request", "text/plain", b"bad id").await;
                }
            }
        } else if let Some(value) = line.strip_prefix("method=") {
            // The transfer method the guest names (a drag sends `drag`):
            // display metadata, parsed and kept with the payload, never a
            // name and never a reason to refuse it.
            method = ClipboardMethod::from_wire(value);
        } else if let Some(value) = line.strip_prefix("name=") {
            names.push(value.trim().to_string());
        } else {
            names.push(line.to_string());
        }
    }
    // The requested id (when present) keys the portal staging dir
    // (see the handler doc); it was validated above (> 0, no dup).
    // Names were validated against `is_valid_clipboard_name` below
    // before any path join, so the staging lookup inherits the same
    // single-segment guarantee as the flat read.
    let staging_dir = requested_id.map(|id| portal_upload_dir(&state.share_dir, id));
    if names.is_empty() {
        return respond(stream, "400 Bad Request", "text/plain", b"no files").await;
    }
    // One pass with a set: the body cap allows a huge name list and the
    // old linear scan per name made duplicate detection quadratic.
    let mut seen_names = std::collections::HashSet::with_capacity(names.len());
    for name in &names {
        if !is_valid_clipboard_name(name) {
            return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
        }
        if !seen_names.insert(name.as_str()) {
            return respond(stream, "400 Bad Request", "text/plain", b"duplicate name").await;
        }
    }
    let mut entries: Vec<(String, Arc<[u8]>)> = Vec::with_capacity(names.len());
    let mut total: usize = 0;
    for name in &names {
        // Prefer this batch's isolated portal staging copy; fall back
        // to the flat share root (older agents, directly-seeded share
        // files). A staging hit is never silently preferred when it
        // is not a file: its metadata flows through the same checks.
        let flat_path = state.share_dir.join(name);
        let path = match &staging_dir {
            Some(dir) => {
                let staged = dir.join(name);
                if tokio::fs::metadata(&staged).await.is_ok() {
                    staged
                } else {
                    flat_path
                }
            }
            None => flat_path,
        };
        // A plain name can still be a link in the share: never read out of the root.
        if crate::dav::ensure_share_containment(&state.share_dir, &path, false)
            .await
            .is_err()
        {
            return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
        }
        let metadata = match tokio::fs::metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() {
            return respond(stream, "404 Not Found", "text/plain", b"not found").await;
        }
        let mut file = match tokio::fs::File::open(&path).await {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            }
            Err(error) => return Err(error.into()),
        };
        // Read at most what the remaining cap allows plus one byte: an
        // oversize file is detected without allocating it whole (the old
        // path trusted metadata.len() and then read everything).
        let remaining = cap_to_usize(policy.limits.max_files_bytes).saturating_sub(total);
        let Some(bytes) = read_capped(&mut file, remaining).await? else {
            return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
        };
        total = total.saturating_add(bytes.len());
        entries.push((name.clone(), Arc::from(bytes)));
    }
    // The payload keeps the method the guest named (a drag stays a drag,
    // so the host starts its own drag instead of writing the clipboard);
    // a body without the line is a clipboard copy by construction.
    let method = method.or(Some(ClipboardMethod::Copy));
    let assigned_id = state
        .clipboard
        .lock()
        .await
        .set_files_with_method(entries, method, origin);
    // The payload now owns the bytes in memory (downloadable by id);
    // the isolated portal staging copy of this batch has served its
    // purpose. Best-effort: a leftover dir is harmless — the next
    // batch with the same upload id overwrites its own files and its
    // registration cleans up again.
    if let Some(dir) = &staging_dir {
        let _ = tokio::fs::remove_dir_all(dir).await;
        // Drop the now-empty staging root too when this was the last
        // batch in flight (`remove_dir` fails harmlessly while other
        // batches still stage), so the share root the guest mounts
        // never accumulates an empty `.portal-uploads/` husk.
        if let Some(parent) = dir.parent() {
            let _ = tokio::fs::remove_dir(parent).await;
        }
    }
    count_accepted_post(state, origin.is_host(), ClipboardKind::Files).await;
    respond(
        stream,
        "200 OK",
        "text/plain",
        assigned_id.to_string().as_bytes(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use crate::tests::{fixture, http_request, request};

    /// The line and JSON meta endpoints are two spellings of one value:
    /// the legacy line body must carry exactly the fields of the canonical
    /// `ClipboardMeta` the JSON endpoint serializes, for every kind. (The
    /// text itself stays on the legacy `/clipboard` mirror, as before.)
    #[test]
    fn the_line_and_json_meta_spell_the_same_payload() {
        use crate::{ClipboardFileMeta, ClipboardKind, ClipboardMeta, ClipboardMethod};

        let metas = [
            ClipboardMeta {
                kind: ClipboardKind::Text,
                id: 3,
                text: Some(String::from("hi")),
                files: Vec::new(),
                size: None,
                mime: None,
                method: Some(ClipboardMethod::Copy),
            },
            ClipboardMeta {
                kind: ClipboardKind::Files,
                id: 4,
                text: None,
                files: vec![
                    ClipboardFileMeta {
                        name: String::from("a.txt"),
                        size: 3,
                    },
                    ClipboardFileMeta {
                        name: String::from("b.bin"),
                        size: 4,
                    },
                ],
                size: None,
                mime: None,
                method: None,
            },
            ClipboardMeta {
                kind: ClipboardKind::Image,
                id: 5,
                text: None,
                files: Vec::new(),
                size: Some(68),
                mime: Some(String::from("image/png")),
                method: Some(ClipboardMethod::Drag),
            },
        ];
        for meta in metas {
            let decoded: ClipboardMeta =
                serde_json::from_str(&meta.to_json()).expect("the JSON form parses");
            assert_eq!(decoded, meta, "the JSON form is the canonical value");

            let lines = meta.to_lines();
            let mut names: Vec<String> = Vec::new();
            let mut sizes: Vec<u64> = Vec::new();
            let mut method: Option<String> = None;
            for line in lines.lines() {
                if let Some(value) = line.strip_prefix("name=") {
                    names.push(value.to_owned());
                } else if let Some(value) = line.strip_prefix("size=") {
                    sizes.push(value.parse().expect("numeric size"));
                } else if let Some(value) = line.strip_prefix("method=") {
                    method = Some(value.to_owned());
                } else if let Some(value) = line.strip_prefix("kind=") {
                    assert_eq!(value, meta.kind.as_str());
                } else if let Some(value) = line.strip_prefix("id=") {
                    assert_eq!(value.parse::<u64>().expect("numeric id"), meta.id);
                } else {
                    panic!("unknown meta line: {line}");
                }
            }
            assert_eq!(method, meta.method.map(|method| method.as_str().to_owned()));
            match meta.kind {
                ClipboardKind::Files => {
                    assert_eq!(
                        names,
                        meta.files
                            .iter()
                            .map(|file| file.name.clone())
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(
                        sizes,
                        meta.files.iter().map(|file| file.size).collect::<Vec<_>>()
                    );
                }
                ClipboardKind::Image => {
                    assert_eq!(sizes, vec![meta.size.expect("image meta carries its size")]);
                }
                ClipboardKind::Text => {
                    assert!(names.is_empty() && sizes.is_empty());
                }
            }
        }
    }

    /// Duplicate names are refused on both file-posting routes.
    #[tokio::test]
    async fn duplicate_file_names_are_rejected_in_both_file_routes() {
        let fixture = fixture().await;
        let body = br#"{"kind":"files","files":[{"name":"a.txt","data_base64":"YQ=="},{"name":"a.txt","data_base64":"Yg=="}]}"#;
        let response = request(
            fixture.address,
            &http_request("POST", "/clipboard.json", body),
        )
        .await;
        assert!(response.contains("400 Bad Request"), "got: {response}");
        assert!(response.contains("duplicate name"), "got: {response}");

        tokio::fs::create_dir_all(&fixture.share)
            .await
            .expect("share");
        tokio::fs::write(fixture.share.join("dup.txt"), b"x")
            .await
            .expect("file");
        let response = request(
            fixture.address,
            &http_request(
                "POST",
                "/clipboard/from-files",
                b"name=dup.txt\nname=dup.txt\n",
            ),
        )
        .await;
        assert!(response.contains("400 Bad Request"), "got: {response}");
        assert!(response.contains("duplicate name"), "got: {response}");
    }

    /// The name is plain but the share can hold a link: a linked name that
    /// resolves outside the share is refused with `400 unsafe name` before
    /// any metadata/read touches the target, while a normal share file still
    /// registers.
    #[tokio::test]
    async fn clipboard_from_files_refuses_a_share_link_that_escapes() {
        let fixture = fixture().await;
        tokio::fs::create_dir_all(&fixture.share)
            .await
            .expect("share dir");
        tokio::fs::write(fixture.share.join("plain.txt"), b"plain")
            .await
            .expect("plain file");
        let outside = fixture
            .share
            .parent()
            .expect("share parent")
            .join("outside");
        tokio::fs::create_dir_all(&outside)
            .await
            .expect("outside dir");
        tokio::fs::write(outside.join("secret.txt"), b"secret")
            .await
            .expect("secret");
        let link = fixture.share.join("link");
        if !reims_testkit::make_symlink(&outside, &link) {
            return;
        }

        let response = request(
            fixture.address,
            &http_request("POST", "/clipboard/from-files", b"name=link\n"),
        )
        .await;
        assert!(response.contains("400 Bad Request"), "got: {response}");
        assert!(response.contains("unsafe name"), "got: {response}");

        let response = request(
            fixture.address,
            &http_request("POST", "/clipboard/from-files", b"name=plain.txt\n"),
        )
        .await;
        assert!(response.contains("200 OK"), "got: {response}");
    }

    /// The from-files body's `method=` line is metadata, never a file
    /// name: a drag registration is accepted and keeps `drag` on the
    /// payload's meta, so the host starts its own drag instead of
    /// writing the clipboard (a body without the line stays `copy`).
    #[tokio::test]
    async fn clipboard_from_files_keeps_the_named_method() {
        let fixture = fixture().await;
        tokio::fs::create_dir_all(&fixture.share)
            .await
            .expect("share dir");
        tokio::fs::write(fixture.share.join("a.txt"), b"abc")
            .await
            .expect("file");
        let response = request(
            fixture.address,
            &http_request(
                "POST",
                "/clipboard/from-files",
                b"id=3\nmethod=drag\nname=a.txt\n",
            ),
        )
        .await;
        assert!(response.contains("200 OK"), "got: {response}");
        let meta = request(
            fixture.address,
            &http_request("GET", "/clipboard/meta", b""),
        )
        .await;
        assert!(meta.contains("method=drag"), "got: {meta}");
        assert!(meta.contains("name=a.txt"), "got: {meta}");
    }
}
