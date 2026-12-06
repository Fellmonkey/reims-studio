//! Connection handling and routing: read one request per connection
//! (streaming WebDAV PUT bodies straight to disk, buffering everything
//! else under a size cap), then route it to the health/bootstrap,
//! clipboard and file-portal handlers or on to WebDAV.

use std::sync::Arc;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::time::timeout;

use reims_core::contracts::is_safe_name;

use crate::dav::{dispatch_dav, handle_dav_put, is_dav_path};
use crate::http::{authorized, find_headers, header_value, parse_request_line, respond};
use crate::{
    BridgeConfig, BridgeError, MAX_BODY_BYTES, MAX_HEADER_BYTES, MAX_NETWORK_REPORT_CHARS,
    REQUEST_TIMEOUT, State,
};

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
    // One-time guest bootstrap. It is public because the guest has no token
    // yet; the host is only reachable from the guest through SLIRP.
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
    if is_dav_path(target) {
        return dispatch_dav(stream, state, method, target, header).await;
    }

    match (method, target) {
        ("GET", "/clipboard") => {
            let text = state.clipboard.lock().await.clone();
            respond(
                stream,
                "200 OK",
                "text/plain; charset=utf-8",
                text.as_bytes(),
            )
            .await
        }
        ("POST", "/clipboard") => {
            let text = String::from_utf8_lossy(body).into_owned();
            *state.clipboard.lock().await = text;
            respond(stream, "204 No Content", "text/plain", b"").await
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
            let name = &path["/files/".len()..];
            if !is_safe_name(name) {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            }
            let file = state.share_dir.join(name);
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
            let name = &path["/files/".len()..];
            if !is_safe_name(name) {
                return respond(stream, "400 Bad Request", "text/plain", b"unsafe name").await;
            }
            tokio::fs::create_dir_all(&state.share_dir).await?;
            tokio::fs::write(state.share_dir.join(name), body).await?;
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        _ => respond(stream, "404 Not Found", "text/plain", b"not found").await,
    }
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
/// Returns [`BridgeError::Io`] when the port cannot be bound.
pub async fn serve(config: BridgeConfig) -> Result<(), BridgeError> {
    let listener = TcpListener::bind(("127.0.0.1", config.port)).await?;
    serve_on(listener, config).await
}

/// Serves the bridge on an already bound listener; useful for tests.
///
/// # Errors
///
/// Returns [`BridgeError::Io`] when an accept fails.
pub async fn serve_on(listener: TcpListener, config: BridgeConfig) -> Result<(), BridgeError> {
    let state = Arc::new(State {
        token: config.token,
        share_dir: config.share_dir,
        clipboard: Mutex::new(String::new()),
        network_report: Mutex::new(String::new()),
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
