//! Connection handling and routing: read one request per connection
//! (streaming WebDAV PUT bodies straight to disk, buffering everything
//! else under a size cap), then route it to the health/bootstrap,
//! clipboard and file-portal handlers or on to WebDAV.

mod clipboard_http;
mod dispatch;
pub(crate) mod dns;
mod manifest;

use std::sync::Arc;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::dav::{handle_dav_put, is_dav_path};
use crate::http::{find_headers, header_value, parse_request_line, respond};
use crate::{
    BridgeConfig, BridgeError, ClipboardState, MAX_HEADER_BYTES, REQUEST_TIMEOUT, State,
    buffered_body_cap,
};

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
    // The cap derives from the live clipboard policy snapshot, so a
    // raised limit reaches its handler instead of dying at this gate
    // (and a lowered one tightens the gate with it); at the default
    // limits it is exactly `MAX_BODY_BYTES`. The handlers' decoded
    // caps stay authoritative for clipboard payloads — this gate only
    // bounds what gets buffered.
    let body_cap = buffered_body_cap(&state.clipboard_policy_snapshot().limits);
    if content_length > body_cap {
        respond(
            &mut stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await?;
        return Err(BridgeError::InvalidRequest(format!(
            "body of {content_length} bytes exceeds {body_cap}"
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
    dispatch::dispatch(&mut stream, &state, &method, &target, &body, &header).await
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
        drop_token: config.drop_token,
        host_drop_queue: Mutex::new(std::collections::VecDeque::new()),
        share_dir: config.share_dir,
        folders: config.folders,
        clipboard: Mutex::new(ClipboardState::default()),
        dav_locks: Mutex::new(std::collections::HashMap::new()),
        dav_case_insensitive,
        input_queue: Mutex::new(Vec::new()),
        network_report: Mutex::new(String::new()),
        paste: Mutex::new(crate::PasteState::default()),
        active_window: Mutex::new(None),
        clipboard_policy: config.clipboard_policy.clone(),
        clipboard_stats: Mutex::new(crate::ClipboardStats::default()),
        dns_policy: config.dns_policy.clone(),
        dns_resolver: config.dns_resolver.clone(),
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
