use tokio::net::TcpStream;

use reims_core::contracts::{has_windows_prefix, is_safe_name};

use super::dns;
use super::manifest;
use super::{clipboard_bytes, clipboard_http};
use crate::dav::{dispatch_dav, ensure_share_containment, is_dav_path};
use crate::http::{authorized, base64_encode, header_value, respond, respond_file};
use crate::{
    BridgeError, DragEffect, DragInGuestEvent, HostDragEvent, HostDragPhase,
    MAX_ACTIVE_WINDOW_BYTES, MAX_HOST_DRAG_BYTES, MAX_INPUT_QUEUE, MAX_INPUT_TEXT_BYTES,
    MAX_NETWORK_REPORT_CHARS, PORTAL_UPLOAD_ID_HEADER, State, parse_portal_upload_id,
    portal_upload_dir,
};

/// Decodes and validates one `/files/<name>` portal segment: clients
/// percent-encode names containing spaces (a raw space cannot appear in
/// a request target), and the decoded form must satisfy the shared
/// safe-name policy before it joins the share directory.
///
/// `is_safe_name` alone is not join-safe on Windows: a drive-prefixed
/// segment (`C:`, `C:foo`) makes `Path::join` replace the base, and any
/// colon names an NTFS alternate data stream. Both are refused here; the
/// DAV resolver in `dav.rs` applies the same rule to its segments.
fn portal_name(segment: &str) -> Option<String> {
    let decoded = crate::dav::percent_decode(segment).ok()?;
    let join_safe = !has_windows_prefix(&decoded) && !decoded.contains(':');
    (is_safe_name(&decoded) && join_safe).then_some(decoded)
}

pub(super) async fn dispatch(
    stream: &mut TcpStream,
    state: &State,
    method: &str,
    target: &str,
    body: Vec<u8>,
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
    // under the SLIRP trust boundary. With guest tools off the route is
    // explicitly closed instead of serving a stale payload.
    if method == "GET" && (target == "/bootstrap" || target.starts_with("/bootstrap?")) {
        if !guest_tools_enabled(state) {
            return respond(
                stream,
                "403 Forbidden",
                "text/plain",
                b"guest tools disabled",
            )
            .await;
        }
        return manifest::handle_bootstrap(stream, state, target).await;
    }
    // Recovery-phase autoinstall script: public for the same
    // SLIRP-boundary reason as `/bootstrap` above (the guest in
    // Recovery has no token yet); it carries no secrets.
    if target == "/reims-install" && method == "GET" {
        return manifest::handle_reims_install(stream, state).await;
    }
    // Live host-drag events carry their own token (the guest never learns
    // it), so this route is authorized against the drop token before the
    // guest bridge-token gate below. A drop waits for the guest's effect.
    if target == "/host-drag" && method == "POST" {
        return handle_host_drag(stream, state, &body, header).await;
    }
    // The guest-tools payload lives outside every share root and is served
    // only here, bearer-gated. With the feature off the route answers 403
    // before authentication, so a stale agent learns the switch is off
    // instead of retrying a 404 forever.
    let tools_path = target.split_once('?').map_or(target, |(path, _)| path);
    if method == "GET" && tools_path.starts_with("/tools/") {
        if !guest_tools_enabled(state) {
            return respond(
                stream,
                "403 Forbidden",
                "text/plain",
                b"guest tools disabled",
            )
            .await;
        }
        let name = &tools_path["/tools/".len()..];
        let current = authorized(header, &state.token);
        let reconciling = !current
            && manifest::is_conf_reconcile_file(name)
            && state
                .previous_tokens
                .iter()
                .any(|token| authorized(header, token));
        if !current && !reconciling {
            return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
        }
        return manifest::handle_tools(stream, state, tools_path).await;
    }
    if !authorized(header, &state.token) {
        return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
    }
    // The named-folder list is derived from this bridge's own mounted
    // folders, never from a guest-writable file in the shared root: one
    // VM's `shared_folders` cannot leak into another VM's mounts.
    if method == "GET" && tools_path == "/dav/.reims-folders" {
        let names: Vec<&str> = state
            .folders
            .iter()
            .filter(|folder| folder.id != "share")
            .map(|folder| folder.id.as_str())
            .collect();
        let text = names.join("\n");
        return respond(
            stream,
            "200 OK",
            "text/plain; charset=utf-8",
            text.as_bytes(),
        )
        .await;
    }
    if method == "GET" && target.starts_with("/dav-manifest/") {
        return manifest::handle_manifest(stream, state, target).await;
    }
    if is_dav_path(target) {
        return dispatch_dav(stream, state, method, target, header, &body).await;
    }

    // Only the clipboard routes read a query string (the longpoll
    // `?since=&wait=` form); DAV and the manifest above keep the raw
    // target untouched.
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    match (method, path) {
        ("POST", "/dns-query") => dns::handle_dns_query(stream, state, &body).await,
        ("GET", "/drag-in/poll") => handle_drag_in_poll(stream, state, query).await,
        ("POST", "/drag-in/event") => handle_drag_in_event(stream, state, &body).await,
        ("GET", "/clipboard") => clipboard_http::handle_clipboard_get(stream, state).await,
        ("POST", "/clipboard") => {
            clipboard_http::handle_clipboard_post(stream, state, &body, header).await
        }
        ("GET", "/clipboard.json") => {
            clipboard_http::handle_clipboard_json_get(stream, state, query).await
        }
        ("POST", "/clipboard.json") => {
            clipboard_http::handle_clipboard_json_post(stream, state, body, header).await
        }
        ("GET", "/clipboard/meta") => {
            clipboard_http::handle_clipboard_meta(stream, state, query).await
        }
        ("GET", "/clipboard/stats") => clipboard_http::handle_clipboard_stats(stream, state).await,
        ("POST", "/input/type") => {
            let text = String::from_utf8_lossy(&body).into_owned();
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
                // New typing invalidates the previous paste's completion
                // marker: a CLI waiter starts polling right after its
                // own POST, and must not read the *previous* paste's
                // `done:<seq>` (still on record until the agent stages
                // this text, which can be seconds later) as its own
                // success. The marker reappears only when a paste
                // staged after this queue entry completes.
                if let Some(done) = &mut state.paste.lock().await.done {
                    done.announced = false;
                }
            }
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
        ("POST", "/input/paste") => clipboard_http::handle_paste(stream, state, &body).await,
        ("GET", "/input/paste-pending") => {
            clipboard_http::handle_paste_pending(stream, state).await
        }
        ("POST", "/input/paste-claim") => {
            clipboard_http::handle_paste_claim(stream, state, &body).await
        }
        ("POST", "/input/paste-done") => {
            clipboard_http::handle_paste_done(stream, state, &body).await
        }
        ("POST", "/active-window") => {
            if body.len() > MAX_ACTIVE_WINDOW_BYTES {
                return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
            }
            let Ok(text) = std::str::from_utf8(&body) else {
                return respond(stream, "400 Bad Request", "text/plain", b"not utf8").await;
            };
            if serde_json::from_slice::<serde_json::Value>(&body).is_err() {
                return respond(stream, "400 Bad Request", "text/plain", b"not json").await;
            }
            let text = text.trim();
            *state.active_window.lock().await = Some(text.to_string());
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        ("POST", "/windows") => crate::windows::handle_post(stream, state, &body).await,
        ("GET", "/windows") => crate::windows::handle_get(stream, state).await,
        ("POST", "/menubar") => crate::menubar::handle_post(stream, state, &body).await,
        ("GET", "/menubar") => crate::menubar::handle_get(stream, state).await,
        ("GET", "/active-window") => {
            let report = state.active_window.lock().await.clone();
            match report {
                Some(text) => respond(stream, "200 OK", "application/json", text.as_bytes()).await,
                None => respond(stream, "404 Not Found", "text/plain", b"not reported").await,
            }
        }
        ("GET", "/apps/poll") => {
            crate::apps_jobs::handle_poll(stream, state, crate::AppsChannel::User, query).await
        }
        ("POST", "/apps/result") => {
            crate::apps_jobs::handle_result(stream, state, crate::AppsChannel::User, &body).await
        }
        ("GET", "/apps/root/poll") => {
            crate::apps_jobs::handle_poll(stream, state, crate::AppsChannel::Root, query).await
        }
        ("POST", "/apps/root/result") => {
            crate::apps_jobs::handle_result(stream, state, crate::AppsChannel::Root, &body).await
        }
        ("GET", "/clipboard/image") => {
            clipboard_http::handle_clipboard_image_get(stream, state).await
        }
        ("POST", "/clipboard/image") => {
            clipboard_http::handle_clipboard_image_post(stream, state, &body, header).await
        }
        ("POST", "/clipboard/from-files") => {
            clipboard_http::handle_clipboard_from_files(stream, state, &body, header).await
        }
        ("GET", path) if path.starts_with("/clipboard/bytes/") => {
            clipboard_bytes::handle_clipboard_bytes(stream, state, path).await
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
            let text: String = String::from_utf8_lossy(&body)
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
            // Defense in depth behind `portal_name`: the joined path must
            // stay inside the share root (component-wise, so a Windows
            // drive-relative name could never pass).
            if !file.starts_with(&state.share_dir)
                || ensure_share_containment(&state.share_dir, &file, false)
                    .await
                    .is_err()
            {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            }
            // Stream the file over the connection (it is the same
            // responder the DAV GET arm uses): a portal download must
            // never read the whole file into memory just to copy it out.
            respond_file(stream, &file, false).await
        }
        ("POST", path) if path.starts_with("/files/") => {
            let Some(name) = portal_name(&path["/files/".len()..]) else {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            };
            if manifest::is_host_managed_share_file(&name) {
                return respond(stream, "403 Forbidden", "text/plain", b"host-managed file").await;
            }
            // A guest clipboard batch stamps its upload id: stage the
            // bytes isolated under `.portal-uploads/<id>/` (the batch
            // registers from there and the dir is removed then), so a
            // later batch with the same original name cannot overwrite
            // this batch's portal copy before it registers — and the
            // flat share root (host-served files, the guest's mounted
            // folder) never carries clipboard uploads. No/invalid id:
            // the legacy flat portal storage.
            let target_dir = header_value(header, PORTAL_UPLOAD_ID_HEADER)
                .and_then(parse_portal_upload_id)
                .map_or_else(
                    || state.share_dir.clone(),
                    |id| portal_upload_dir(&state.share_dir, id),
                );
            let file = target_dir.join(&name);
            // Same defense as the GET arm: whatever the staging dir, the
            // final path must stay inside the share root.
            if !file.starts_with(&state.share_dir)
                || ensure_share_containment(&state.share_dir, &file, true)
                    .await
                    .is_err()
            {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            }
            tokio::fs::create_dir_all(&target_dir).await?;
            // The parents may have been created between the check and the
            // write; re-check the final path before touching it.
            if ensure_share_containment(&state.share_dir, &file, true)
                .await
                .is_err()
            {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            }
            tokio::fs::write(&file, &body).await?;
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        _ => respond(stream, "404 Not Found", "text/plain", b"not found").await,
    }
}

/// `POST /host-drag`: one live engine drag event, authorized by the
/// host-drag token. Enter/over/leave answer `204`; a drop waits for the
/// guest's effect and answers `{"effect":"copy"|"none"}`.
async fn handle_host_drag(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
    header: &str,
) -> Result<(), BridgeError> {
    let Some(token) = drag_token(state) else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"host drag disabled",
        )
        .await;
    };
    if !authorized(header, token) {
        return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
    }
    let Some(relay) = state.drag_in.clone() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"host drag disabled",
        )
        .await;
    };
    if body.len() > MAX_HOST_DRAG_BYTES {
        return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
    }
    if std::str::from_utf8(body).is_err() {
        return respond(stream, "400 Bad Request", "text/plain", b"not utf8").await;
    }
    let Ok(event) = serde_json::from_slice::<HostDragEvent>(body) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad json").await;
    };
    if !event.is_valid() {
        return respond(stream, "400 Bad Request", "text/plain", b"invalid drag").await;
    }
    if event.phase != HostDragPhase::Drop {
        relay.handle_host_event(event, None);
        return respond(stream, "204 No Content", "text/plain", b"").await;
    }
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    let handled = relay.handle_host_event(event, Some(reply_tx));
    let effect = if handled {
        tokio::time::timeout(std::time::Duration::from_secs(10), reply_rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(DragEffect::None)
    } else {
        DragEffect::None
    };
    respond(
        stream,
        "200 OK",
        "application/json",
        effect.answer().as_bytes(),
    )
    .await
}

/// `GET /drag-in/poll?wait=<secs>`: one pending drag-in command for the guest
/// agent, long-polled up to `wait` seconds (`25` by default, at most `60`), or
/// `204` when none arrives.
async fn handle_drag_in_poll(
    stream: &mut TcpStream,
    state: &State,
    query: Option<&str>,
) -> Result<(), BridgeError> {
    let Some(relay) = state.drag_in.clone() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"drag-in disabled",
        )
        .await;
    };
    let wait_secs = query
        .and_then(|query| query.split('&').find_map(|pair| pair.strip_prefix("wait=")))
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(25)
        .clamp(1, 60);
    match relay
        .next_command(std::time::Duration::from_secs(wait_secs))
        .await
    {
        Some(command) => {
            if !command.is_valid() {
                return respond(stream, "400 Bad Request", "text/plain", b"bad command").await;
            }
            let body = serde_json::to_string(&command).unwrap_or_default();
            respond(stream, "200 OK", "application/json", body.as_bytes()).await
        }
        None => respond(stream, "204 No Content", "text/plain", b"").await,
    }
}

/// `POST /drag-in/event`: one state report from the guest agent's native
/// drag source (`ready`, `ended`, `failed`).
async fn handle_drag_in_event(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    let Some(relay) = state.drag_in.clone() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"drag-in disabled",
        )
        .await;
    };
    if body.len() > 16 * 1024 {
        return respond(stream, "413 Payload Too Large", "text/plain", b"too large").await;
    }
    let Ok(event) = serde_json::from_slice::<DragInGuestEvent>(body) else {
        return respond(stream, "400 Bad Request", "text/plain", b"bad json").await;
    };
    if !event.is_valid() {
        return respond(stream, "400 Bad Request", "text/plain", b"invalid event").await;
    }
    relay.handle_guest_event(event);
    respond(stream, "204 No Content", "text/plain", b"").await
}

/// The live guest-tools switch, read through the shared handle so toggling
/// it in the launcher takes effect on the running bridge immediately.
fn guest_tools_enabled(state: &State) -> bool {
    *state
        .guest_tools_handle
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The configured host-drag token, `None` when the route is off. An
/// empty token is "off": `authorized` never accepts an empty expected
/// credential (Basic `Og==` decodes to an empty user and password).
fn drag_token(state: &State) -> Option<&str> {
    state
        .drag_token
        .as_deref()
        .filter(|token| !token.is_empty())
}
