//! Connection handling and routing: read one request per connection
//! (streaming WebDAV PUT bodies straight to disk, buffering everything
//! else under a size cap), then route it to the health/bootstrap,
//! clipboard and file-portal handlers or on to WebDAV.

use std::path::Path;
use std::sync::Arc;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::time::timeout;

use reims_core::contracts::{PNG_SIGNATURE, is_safe_name};

use crate::dav::{dispatch_dav, handle_dav_put, is_dav_path};
use crate::http::{
    authorized, base64_decode_strict, base64_encode, find_headers, header_value,
    parse_request_line, respond,
};
use crate::{
    BridgeConfig, BridgeError, ClipboardKind, ClipboardPayload, ClipboardState,
    MAX_ACTIVE_WINDOW_BYTES, MAX_BODY_BYTES, MAX_CLIPBOARD_FILES_BYTES, MAX_CLIPBOARD_IMAGE_BYTES,
    MAX_CLIPBOARD_TEXT_BYTES, MAX_HEADER_BYTES, MAX_INPUT_QUEUE, MAX_INPUT_TEXT_BYTES,
    MAX_NETWORK_REPORT_CHARS, PASTE_REQUEST_TIMEOUT, REQUEST_TIMEOUT, State,
    is_valid_clipboard_name,
};

fn has_png_signature(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_SIGNATURE.len() && bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE
}

/// Decodes and validates one `/files/<name>` portal segment: clients
/// percent-encode names containing spaces (a raw space cannot appear in
/// a request target), and the decoded form must satisfy the shared
/// safe-name policy before it joins the share directory.
fn portal_name(segment: &str) -> Option<String> {
    let decoded = crate::dav::percent_decode(segment).ok()?;
    is_safe_name(&decoded).then_some(decoded)
}

/// True when a strictly padded base64 string is longer than any encoding of
/// `max_decoded` bytes, so oversize payloads are rejected before decoding.
fn base64_len_exceeds(encoded_len: usize, max_decoded: usize) -> bool {
    encoded_len > max_decoded.div_ceil(3) * 4
}

/// One file entry of a `POST /clipboard.json` files payload.
#[derive(serde::Deserialize)]
struct ClipboardFilePost {
    name: String,
    data_base64: String,
}

/// Body of `POST /clipboard.json`; fields other than `kind` are required
/// only for the matching kind and are validated by the handler. Generic
/// over the kind representation so the handler can re-parse with a plain
/// `String` kind to tell an unknown kind string apart from malformed
/// JSON (see the `POST /clipboard.json` handler).
#[derive(serde::Deserialize)]
struct ClipboardPost<K> {
    kind: K,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    files: Option<Vec<ClipboardFilePost>>,
    #[serde(default)]
    png_base64: Option<String>,
}

/// Builds the `GET /clipboard/meta` body for the current payload.
fn clipboard_meta_body(payload: &ClipboardPayload) -> String {
    let mut body = format!("kind={}\nid={}\n", payload.kind().as_str(), payload.id());
    match payload {
        ClipboardPayload::Files { entries, .. } => {
            for (name, _) in entries {
                body.push_str(&format!("name={name}\n"));
            }
        }
        ClipboardPayload::Image { png, .. } => {
            body.push_str(&format!("size={}\n", png.len()));
        }
        ClipboardPayload::Text { .. } => {}
    }
    body
}

/// Parses a claim/done body of the form `<seq>:<token>`: a positive
/// sequence and a non-empty opaque claim token (the presser's own
/// credential for this attempt; see `PasteState`). Anything else —
/// including the tokenless seq-only form the pre-token wire used — is
/// rejected.
fn parse_paste_claim(body: &[u8]) -> Option<(u64, String)> {
    let text = String::from_utf8_lossy(body).trim().to_owned();
    let (seq, token) = text.split_once(':')?;
    let seq: u64 = seq.trim().parse().ok()?;
    let token = token.trim();
    if seq == 0 || token.is_empty() {
        return None;
    }
    Some((seq, token.to_owned()))
}

/// Waits until the host confirms paste sequence `seq` (or the wait budget
/// expires). Polls the paste state on a short cadence: the confirmation
/// arrives through a separate connection, and the launcher notices the
/// pending paste on its own periodic tick.
async fn wait_for_paste_done(state: &State, seq: u64) -> bool {
    let deadline = tokio::time::Instant::now() + PASTE_REQUEST_TIMEOUT;
    loop {
        if state.paste.lock().await.done_seq == seq {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Handles `POST /clipboard/from-files`: text lines `id=<n>` then
/// `name=<safe-name>` (a bare `<n>` first line and bare names are also
/// accepted), reading every named file from the share directory into a
/// files payload honoring the same caps as the JSON endpoint.
async fn handle_clipboard_from_files(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    let Ok(text) = std::str::from_utf8(body) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad body").await;
    };
    let mut requested_id: Option<u64> = None;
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
        } else if let Some(value) = line.strip_prefix("name=") {
            names.push(value.trim().to_string());
        } else {
            names.push(line.to_string());
        }
    }
    let Some(id) = requested_id else {
        return respond(stream, "400 Bad Request", "text/plain", b"missing id").await;
    };
    if names.is_empty() {
        return respond(stream, "400 Bad Request", "text/plain", b"no files").await;
    }
    for (index, name) in names.iter().enumerate() {
        if !is_valid_clipboard_name(name) {
            return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
        }
        if names[..index].contains(name) {
            return respond(stream, "400 Bad Request", "text/plain", b"duplicate name").await;
        }
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(names.len());
    let mut total: usize = 0;
    for name in &names {
        let path = state.share_dir.join(name);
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
        if (total as u64).saturating_add(metadata.len()) > MAX_CLIPBOARD_FILES_BYTES as u64 {
            return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
        }
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                total = total.saturating_add(bytes.len());
                if total > MAX_CLIPBOARD_FILES_BYTES {
                    return respond(stream, "413 Payload Too Large", "text/plain", b"too large")
                        .await;
                }
                entries.push((name.clone(), bytes));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            }
            Err(error) => return Err(error.into()),
        }
    }
    state.clipboard.lock().await.set_files(entries, Some(id));
    respond(stream, "204 No Content", "text/plain", b"").await
}

async fn dispatch(
    stream: &mut TcpStream,
    state: &State,
    method: &str,
    target: &str,
    body: &[u8],
    header: &str,
) -> Result<(), BridgeError> {
    if target == "/health" && method == "GET" {
        return respond(stream, "200 OK", "text/plain", b"ok").await;
    }
    // Guest bootstrap. It is public because the guest has no token yet;
    // the host is only reachable from the guest through SLIRP. Note this
    // is a permanent guest-only credential endpoint, not one-time: anyone
    // who can reach the bridge from inside the guest can refetch install.sh
    // (and the token embedded in it) for the VM's lifetime — accepted
    // under the SLIRP trust boundary.
    if target == "/bootstrap" && method == "GET" {
        return match tokio::fs::read(state.share_dir.join("install.sh")).await {
            Ok(content) => respond(stream, "200 OK", "text/x-shellscript", &content).await,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                respond(stream, "404 Not Found", "text/plain", b"not found").await
            }
            Err(error) => Err(error.into()),
        };
    }
    if !authorized(header, &state.token) {
        return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
    }
    if method == "GET" && target.starts_with("/dav-manifest/") {
        return handle_manifest(stream, state, target).await;
    }
    if is_dav_path(target) {
        return dispatch_dav(stream, state, method, target, header, body).await;
    }

    match (method, target) {
        ("GET", "/clipboard") => {
            // Legacy plaintext mirror: text payloads read as their text,
            // files/image payloads read as an empty body.
            let text = {
                let clipboard = state.clipboard.lock().await;
                match clipboard.payload() {
                    ClipboardPayload::Text { text, .. } => text.clone(),
                    ClipboardPayload::Files { .. } | ClipboardPayload::Image { .. } => {
                        String::new()
                    }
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
        ("POST", "/clipboard") => {
            if body.len() > MAX_CLIPBOARD_TEXT_BYTES {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            let text = String::from_utf8_lossy(body).into_owned();
            state.clipboard.lock().await.set_text(text);
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        ("GET", "/clipboard.json") => {
            let meta = {
                let clipboard = state.clipboard.lock().await;
                clipboard.payload().meta()
            };
            let body = serde_json::to_string(&meta).unwrap_or_default();
            respond(stream, "200 OK", "application/json", body.as_bytes()).await
        }
        ("POST", "/clipboard.json") => {
            // The typed parse rejects unknown kind strings outright. Re-
            // parsing with a plain `String` kind separates that case from
            // malformed JSON and field type errors: the string-kind parse
            // succeeds exactly when the body is otherwise well-formed
            // (every field except `kind` has the same type in both
            // shapes), so an unknown kind keeps its pre-enum
            // `400 unknown kind` response while everything else stays
            // `400 bad json`, byte for byte.
            let post = match serde_json::from_slice::<ClipboardPost<ClipboardKind>>(body) {
                Ok(post) => post,
                Err(_) if serde_json::from_slice::<ClipboardPost<String>>(body).is_ok() => {
                    return respond(stream, "400 Bad Request", "text/plain", b"unknown kind").await;
                }
                Err(_) => {
                    return respond(stream, "400 Bad Request", "text/plain", b"bad json").await;
                }
            };
            match post.kind {
                ClipboardKind::Text => {
                    let Some(text) = post.text else {
                        return respond(stream, "400 Bad Request", "text/plain", b"missing text")
                            .await;
                    };
                    if text.len() > MAX_CLIPBOARD_TEXT_BYTES {
                        return respond(
                            stream,
                            "413 Payload Too Large",
                            "text/plain",
                            b"too large",
                        )
                        .await;
                    }
                    state.clipboard.lock().await.set_text(text);
                }
                ClipboardKind::Files => {
                    let Some(files) = post.files else {
                        return respond(stream, "400 Bad Request", "text/plain", b"missing files")
                            .await;
                    };
                    if files.is_empty() {
                        return respond(stream, "400 Bad Request", "text/plain", b"no files").await;
                    }
                    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len());
                    let mut total: usize = 0;
                    for file in &files {
                        if !is_valid_clipboard_name(&file.name) {
                            return respond(
                                stream,
                                "400 Bad Request",
                                "text/plain",
                                b"unsafe name",
                            )
                            .await;
                        }
                        if entries.iter().any(|(name, _)| name == &file.name) {
                            return respond(
                                stream,
                                "400 Bad Request",
                                "text/plain",
                                b"duplicate name",
                            )
                            .await;
                        }
                        if base64_len_exceeds(
                            file.data_base64.len(),
                            MAX_CLIPBOARD_FILES_BYTES - total,
                        ) {
                            return respond(
                                stream,
                                "413 Payload Too Large",
                                "text/plain",
                                b"too large",
                            )
                            .await;
                        }
                        let Some(bytes) = base64_decode_strict(&file.data_base64) else {
                            return respond(stream, "400 Bad Request", "text/plain", b"bad base64")
                                .await;
                        };
                        total = total.saturating_add(bytes.len());
                        if total > MAX_CLIPBOARD_FILES_BYTES {
                            return respond(
                                stream,
                                "413 Payload Too Large",
                                "text/plain",
                                b"too large",
                            )
                            .await;
                        }
                        entries.push((file.name.clone(), bytes));
                    }
                    state.clipboard.lock().await.set_files(entries, None);
                }
                ClipboardKind::Image => {
                    let Some(png_base64) = post.png_base64 else {
                        return respond(stream, "400 Bad Request", "text/plain", b"missing image")
                            .await;
                    };
                    if base64_len_exceeds(png_base64.len(), MAX_CLIPBOARD_IMAGE_BYTES) {
                        return respond(
                            stream,
                            "413 Payload Too Large",
                            "text/plain",
                            b"too large",
                        )
                        .await;
                    }
                    let Some(png) = base64_decode_strict(&png_base64) else {
                        return respond(stream, "400 Bad Request", "text/plain", b"bad base64")
                            .await;
                    };
                    if png.len() > MAX_CLIPBOARD_IMAGE_BYTES {
                        return respond(
                            stream,
                            "413 Payload Too Large",
                            "text/plain",
                            b"too large",
                        )
                        .await;
                    }
                    if !has_png_signature(&png) {
                        return respond(stream, "400 Bad Request", "text/plain", b"not a png")
                            .await;
                    }
                    state.clipboard.lock().await.set_image(png);
                }
            }
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        ("GET", "/clipboard/meta") => {
            let body = {
                let clipboard = state.clipboard.lock().await;
                clipboard_meta_body(clipboard.payload())
            };
            respond(
                stream,
                "200 OK",
                "text/plain; charset=utf-8",
                body.as_bytes(),
            )
            .await
        }
        ("GET", "/clipboard/ack") => {
            let id = state.clipboard.lock().await.last_acked_id();
            respond(stream, "200 OK", "text/plain", id.to_string().as_bytes()).await
        }
        ("POST", "/clipboard/ack") => {
            let text = String::from_utf8_lossy(body);
            match text.trim().parse::<u64>() {
                Ok(id) => {
                    state.clipboard.lock().await.set_last_acked_id(id);
                    respond(stream, "204 No Content", "text/plain", b"").await
                }
                Err(_) => respond(stream, "400 Bad Request", "text/plain", b"bad id").await,
            }
        }
        ("POST", "/input/type") => {
            let text = String::from_utf8_lossy(body).into_owned();
            if text.is_empty() {
                return respond(stream, "400 Bad Request", "text/plain", b"empty text").await;
            }
            if text.len() > MAX_INPUT_TEXT_BYTES {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            let queued = {
                let mut queue = state.input_queue.lock().await;
                if queue.len() >= MAX_INPUT_QUEUE {
                    false
                } else {
                    queue.push(text);
                    true
                }
            };
            if queued {
                respond(stream, "204 No Content", "text/plain", b"").await
            } else {
                respond(
                    stream,
                    "429 Too Many Requests",
                    "text/plain",
                    b"input queue full",
                )
                .await
            }
        }
        ("GET", "/input/drain") => {
            let drained = std::mem::take(&mut *state.input_queue.lock().await);
            let body = drained
                .iter()
                .map(|text| base64_encode(text.as_bytes()))
                .collect::<Vec<_>>()
                .join("\n");
            respond(
                stream,
                "200 OK",
                "text/plain; charset=utf-8",
                body.as_bytes(),
            )
            .await
        }
        ("POST", "/input/paste") => {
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
        ("GET", "/input/paste-pending") => {
            let pending = state.paste.lock().await.pending;
            let body = pending.map_or_else(String::new, |seq| seq.to_string());
            respond(
                stream,
                "200 OK",
                "text/plain; charset=utf-8",
                body.as_bytes(),
            )
            .await
        }
        ("POST", "/input/paste-claim") => {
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
        ("POST", "/input/paste-done") => {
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
                    paste.done_seq = seq;
                    paste.done_token = Some(claim_token);
                    DoneDecision::Done
                } else if paste.done_seq == seq {
                    if paste.done_token.as_deref() == Some(claim_token.as_str()) {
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
        ("POST", "/active-window") => {
            if body.len() > MAX_ACTIVE_WINDOW_BYTES {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            let Ok(text) = std::str::from_utf8(body) else {
                return respond(stream, "400 Bad Request", "text/plain", b"not utf8").await;
            };
            if serde_json::from_slice::<serde_json::Value>(body).is_err() {
                return respond(stream, "400 Bad Request", "text/plain", b"not json").await;
            }
            let text = text.trim();
            *state.active_window.lock().await = Some(text.to_string());
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        ("GET", "/active-window") => {
            let report = state.active_window.lock().await.clone();
            match report {
                Some(text) => respond(stream, "200 OK", "application/json", text.as_bytes()).await,
                None => respond(stream, "404 Not Found", "text/plain", b"not reported").await,
            }
        }
        ("GET", "/clipboard/image") => {
            let png = {
                let clipboard = state.clipboard.lock().await;
                match clipboard.payload() {
                    ClipboardPayload::Image { png, .. } => Some(png.clone()),
                    _ => None,
                }
            };
            match png {
                Some(png) => respond(stream, "200 OK", "image/png", &png).await,
                None => respond(stream, "404 Not Found", "text/plain", b"not found").await,
            }
        }
        ("POST", "/clipboard/image") => {
            if body.len() > MAX_CLIPBOARD_IMAGE_BYTES {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            if !has_png_signature(body) {
                return respond(stream, "400 Bad Request", "text/plain", b"not a png").await;
            }
            state.clipboard.lock().await.set_image(body.to_vec());
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        ("POST", "/clipboard/from-files") => handle_clipboard_from_files(stream, state, body).await,
        ("GET", path) if path.starts_with("/clipboard/bytes/") => {
            let rest = &path["/clipboard/bytes/".len()..];
            let requested: Option<(u64, String)> = match rest.split_once('/') {
                Some((id_text, raw_name)) if !raw_name.contains('/') => id_text
                    .parse::<u64>()
                    .ok()
                    .zip(crate::dav::percent_decode(raw_name).ok()),
                _ => None,
            };
            let bytes = match requested {
                Some((id, name)) => {
                    let clipboard = state.clipboard.lock().await;
                    match clipboard.payload() {
                        ClipboardPayload::Files {
                            id: payload_id,
                            entries,
                        } if *payload_id == id => entries
                            .iter()
                            .find(|(entry_name, _)| entry_name == &name)
                            .map(|(_, bytes)| bytes.clone()),
                        _ => None,
                    }
                }
                None => None,
            };
            match bytes {
                Some(bytes) => respond(stream, "200 OK", "application/octet-stream", &bytes).await,
                None => respond(stream, "404 Not Found", "text/plain", b"not found").await,
            }
        }
        ("GET", "/network") => {
            let text = state.network_report.lock().await.clone();
            respond(
                stream,
                "200 OK",
                "text/plain; charset=utf-8",
                text.as_bytes(),
            )
            .await
        }
        ("POST", "/network") => {
            let text: String = String::from_utf8_lossy(body)
                .chars()
                .take(MAX_NETWORK_REPORT_CHARS)
                .collect();
            *state.network_report.lock().await = text;
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        ("GET", path) if path.starts_with("/files/") => {
            let Some(name) = portal_name(&path["/files/".len()..]) else {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            };
            let file = state.share_dir.join(&name);
            match tokio::fs::read(&file).await {
                Ok(content) => {
                    respond(stream, "200 OK", "application/octet-stream", &content).await
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    respond(stream, "404 Not Found", "text/plain", b"not found").await
                }
                Err(error) => Err(error.into()),
            }
        }
        ("POST", path) if path.starts_with("/files/") => {
            let Some(name) = portal_name(&path["/files/".len()..]) else {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            };
            tokio::fs::create_dir_all(&state.share_dir).await?;
            tokio::fs::write(state.share_dir.join(&name), body).await?;
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        _ => respond(stream, "404 Not Found", "text/plain", b"not found").await,
    }
}
/// `GET /dav-manifest/<folder-id>`: one tab-separated line per regular
/// file below the folder — base64 relative path, size, mtime epoch
/// seconds — sorted by path. The guest agent's HTTP sync fallback diffs
/// this against its local state instead of parsing PROPFIND XML.
async fn handle_manifest(
    stream: &mut TcpStream,
    state: &State,
    target: &str,
) -> Result<(), BridgeError> {
    let id = target
        .strip_prefix("/dav-manifest/")
        .unwrap_or_default()
        .trim_matches('/');
    let Some(mount) = state.folders.iter().find(|folder| folder.id == id) else {
        return respond(stream, "404 Not Found", "text/plain", b"unknown folder").await;
    };
    let root = mount.dir.clone();
    let mut entries: Vec<(String, u64, u64)> = Vec::new();
    collect_manifest(&root, &root, &mut entries).await?;
    entries.sort();
    let mut body = String::new();
    for (relative, size, mtime) in entries {
        body.push_str(&format!(
            "{}\t{size}\t{mtime}\n",
            base64_encode(relative.as_bytes())
        ));
    }
    respond(
        stream,
        "200 OK",
        "text/plain; charset=utf-8",
        body.as_bytes(),
    )
    .await
}

/// Recursively collects `(relative path, size, mtime epoch)` for every
/// regular file below `dir`. Symlinks are skipped, never followed.
fn collect_manifest<'a>(
    dir: &'a Path,
    base: &'a Path,
    out: &'a mut Vec<(String, u64, u64)>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), BridgeError>> + Send + 'a>> {
    Box::pin(async move {
        let mut listing = match tokio::fs::read_dir(dir).await {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        while let Some(entry) = listing.next_entry().await? {
            let file_type = entry.file_type().await?;
            let path = entry.path();
            if file_type.is_dir() {
                collect_manifest(&path, base, out).await?;
            } else if file_type.is_file() {
                let metadata = entry.metadata().await?;
                if let Ok(relative) = path.strip_prefix(base) {
                    let joined = relative
                        .components()
                        .map(|component| component.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    if !joined.is_empty() {
                        let mtime = metadata
                            .modified()
                            .ok()
                            .and_then(|modified| {
                                modified.duration_since(std::time::UNIX_EPOCH).ok()
                            })
                            .map_or(0, |elapsed| elapsed.as_secs());
                        out.push((joined, metadata.len(), mtime));
                    }
                }
            }
        }
        Ok(())
    })
}

async fn handle_connection(mut stream: TcpStream, state: Arc<State>) -> Result<(), BridgeError> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = timeout(REQUEST_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| BridgeError::Timeout)??;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_headers(&buffer) {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return respond(
                &mut stream,
                "431 Too Large",
                "text/plain",
                b"headers too large",
            )
            .await;
        }
    };
    if header_end > MAX_HEADER_BYTES {
        respond(
            &mut stream,
            "431 Too Large",
            "text/plain",
            b"headers too large",
        )
        .await?;
        return Err(BridgeError::InvalidRequest(format!(
            "{header_end} header bytes exceed {MAX_HEADER_BYTES}"
        )));
    }
    let header = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let (method, target) = match parse_request_line(&header) {
        Ok(request) => request,
        Err(error) => {
            respond(
                &mut stream,
                "400 Bad Request",
                "text/plain",
                b"malformed request",
            )
            .await?;
            return Err(error);
        }
    };
    let content_length = match header_value(&header, "content-length") {
        Some(value) => match value.parse::<usize>() {
            Ok(length) => length,
            Err(_) => {
                respond(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain",
                    b"bad content-length",
                )
                .await?;
                return Err(BridgeError::InvalidRequest(format!(
                    "bad content-length {value}"
                )));
            }
        },
        None => 0,
    };
    // WebDAV uploads stream straight to disk, so they skip the buffered cap
    // and enforce MAX_DAV_BYTES while streaming instead.
    if method == "PUT" && is_dav_path(&target) {
        let initial = buffer[header_end + 4..].to_vec();
        return handle_dav_put(
            &mut stream,
            &state,
            &header,
            &target,
            content_length,
            initial,
        )
        .await;
    }
    // An oversized body is refused before a single byte of it is buffered:
    // silently truncating it would corrupt uploads and hide the failure.
    if content_length > MAX_BODY_BYTES {
        respond(
            &mut stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await?;
        return Err(BridgeError::InvalidRequest(format!(
            "body of {content_length} bytes exceeds {MAX_BODY_BYTES}"
        )));
    }

    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = timeout(REQUEST_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| BridgeError::Timeout)??;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    if body.len() < content_length {
        respond(
            &mut stream,
            "400 Bad Request",
            "text/plain",
            b"truncated body",
        )
        .await?;
        return Err(BridgeError::InvalidRequest(format!(
            "body of {} bytes is shorter than {content_length}",
            body.len()
        )));
    }
    body.truncate(content_length);
    dispatch(&mut stream, &state, &method, &target, &body, &header).await
}
/// Serves the bridge on loopback at `config.port`.
///
/// # Errors
///
/// Returns [`BridgeError::InvalidRequest`] when `config.port` is 0 or the
/// bearer token is empty, and [`BridgeError::Io`] when the port cannot be
/// bound.
pub async fn serve(config: BridgeConfig) -> Result<(), BridgeError> {
    config.validate_for_serve(true)?;
    let listener = TcpListener::bind(("127.0.0.1", config.port)).await?;
    serve_on(listener, config).await
}

/// Serves the bridge on an already bound listener; useful for tests. The
/// configured port is not consulted (the listener is already bound), so
/// port 0 is accepted here; it is refused by [`serve`] instead.
///
/// # Errors
///
/// Returns [`BridgeError::InvalidRequest`] when the bearer token is empty,
/// and [`BridgeError::Io`] when an accept fails.
pub async fn serve_on(listener: TcpListener, config: BridgeConfig) -> Result<(), BridgeError> {
    config.validate_for_serve(false)?;
    // Probe each share root once: case folding of lock keys must follow the
    // filesystem, not the OS (a Linux host can serve exFAT, which is
    // case-insensitive, while a case-sensitive filesystem on Windows or
    // macOS must not fold). Roots that do not exist yet are inconclusive and
    // fall back to the host OS default.
    let mut dav_case_insensitive = std::collections::HashMap::new();
    for dir in config
        .folders
        .iter()
        .map(|folder| &folder.dir)
        .chain(std::iter::once(&config.share_dir))
    {
        dav_case_insensitive
            .entry(dir.clone())
            .or_insert_with(|| crate::dav::case_insensitive_root(dir));
    }
    let state = Arc::new(State {
        token: config.token,
        share_dir: config.share_dir,
        folders: config.folders,
        clipboard: Mutex::new(ClipboardState::default()),
        dav_locks: Mutex::new(std::collections::HashMap::new()),
        dav_case_insensitive,
        input_queue: Mutex::new(Vec::new()),
        network_report: Mutex::new(String::new()),
        paste: Mutex::new(crate::PasteState::default()),
        active_window: Mutex::new(None),
    });
    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            // A failed client connection cannot stop the portal.
            let _ = handle_connection(stream, state).await;
        });
    }
}
