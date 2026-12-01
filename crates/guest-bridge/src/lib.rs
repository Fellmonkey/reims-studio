//! Authenticated HTTP portal and clipboard sync for the guest.
//!
//! QEMU user networking exposes the host as `10.222.0.2`; the guest agent
//! connects to `http://10.222.0.2:<bridge_port>` with a bearer token. The
//! bridge itself binds to loopback only and uses no `guestfwd`.
//!
//! # Quick start
//!
//! ```no_run
//! use std::path::PathBuf;
//!
//! use reims_guest_bridge::{serve, BridgeConfig};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let config = BridgeConfig::new(8080, String::from("secret"), PathBuf::from("share"));
//! serve(config).await?;
//! # Ok(())
//! # }
//! ```

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::time::timeout;

use reims_core::contracts::is_safe_name;

/// Address of the host in the SLIRP network.
pub const SLIRP_GATEWAY: &str = "10.222.0.2";
/// Maximum accepted request body.
pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Maximum accepted header size.
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Failures of the guest bridge.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// sockets or file I/O failed.
    #[error("bridge I/O failure: {0}")]
    Io(#[from] std::io::Error),
    /// The request exceeded a size or time limit.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// A connection timed out.
    #[error("request timed out")]
    Timeout,
}

/// Configuration of one bridge instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeConfig {
    /// TCP port on loopback, reachable from the guest via `10.222.0.2`.
    pub port: u16,
    /// Bearer token shared with the guest agent.
    pub token: String,
    /// Directory for the file portal.
    pub share_dir: PathBuf,
}

impl BridgeConfig {
    /// Creates a bridge configuration.
    pub fn new(port: u16, token: impl Into<String>, share_dir: impl Into<PathBuf>) -> Self {
        Self {
            port,
            token: token.into(),
            share_dir: share_dir.into(),
        }
    }
}

struct State {
    token: String,
    share_dir: PathBuf,
    clipboard: Mutex<String>,
}

fn find_headers(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Returns the value of header `name`, case-insensitively.
///
/// Both the bearer token and `Content-Length` are read through this helper so
/// the header grammar lives in one place.
fn header_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

fn parse_request_line(header: &str) -> Result<(String, String), BridgeError> {
    let line = header.lines().next().unwrap_or_default();
    let mut words = line.split_whitespace();
    let method = words.next().unwrap_or_default();
    let target = words.next().unwrap_or_default();
    let version = words.next().unwrap_or_default();
    if method.is_empty() || target.is_empty() {
        return Err(BridgeError::InvalidRequest(String::from(
            "malformed request line",
        )));
    }
    if !matches!(method, "GET" | "POST") {
        return Err(BridgeError::InvalidRequest(format!(
            "unsupported method {method}"
        )));
    }
    if !version.starts_with("HTTP/") {
        return Err(BridgeError::InvalidRequest(String::from(
            "missing HTTP version",
        )));
    }
    if !target.starts_with('/') {
        return Err(BridgeError::InvalidRequest(format!(
            "unsupported target {target}"
        )));
    }
    Ok((method.to_owned(), target.to_owned()))
}

async fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), BridgeError> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

fn bearer(header: &str) -> Option<&str> {
    header_value(header, "authorization")?.strip_prefix("Bearer ")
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
    if bearer(header) != Some(state.token.as_str()) {
        return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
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

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        address: SocketAddr,
        server: tokio::task::JoinHandle<Result<(), BridgeError>>,
        share: PathBuf,
    }

    async fn fixture() -> Fixture {
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path().join("share");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let config = BridgeConfig::new(0, "secret", share.clone());
        let server = tokio::spawn(serve_on(listener, config));
        Fixture {
            _directory: directory,
            address,
            server,
            share,
        }
    }

    async fn request(address: SocketAddr, raw: &[u8]) -> String {
        let mut stream = TcpStream::connect(address).await.expect("connect");
        stream.write_all(raw).await.expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.expect("read");
        String::from_utf8_lossy(&response).into_owned()
    }

    #[tokio::test]
    async fn health_is_public() {
        let fixture = fixture().await;
        let response = request(
            fixture.address,
            b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(response.contains("200 OK"));
        assert!(response.ends_with("ok"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn bootstrap_script_is_public() {
        let fixture = fixture().await;
        tokio::fs::create_dir_all(&fixture.share)
            .await
            .expect("share dir");
        tokio::fs::write(fixture.share.join("install.sh"), b"echo bootstrap")
            .await
            .expect("write script");
        let response = request(
            fixture.address,
            b"GET /bootstrap HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(response.contains("200 OK"));
        assert!(response.ends_with("echo bootstrap"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn token_is_required() {
        let fixture = fixture().await;
        let response = request(
            fixture.address,
            b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(response.contains("401 Unauthorized"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn clipboard_round_trips() {
        let fixture = fixture().await;
        let post = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: 5\r\n\r\nhello";
        let response = request(fixture.address, post).await;
        assert!(response.contains("204 No Content"));
        let response = request(
            fixture.address,
            b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.ends_with("hello"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn files_upload_and_download() {
        let fixture = fixture().await;
        let post = b"POST /files/note.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: 7\r\n\r\ncontent";
        assert!(
            request(fixture.address, post)
                .await
                .contains("204 No Content")
        );
        assert_eq!(
            tokio::fs::read(fixture.share.join("note.txt"))
                .await
                .expect("uploaded file"),
            b"content"
        );
        let response = request(
            fixture.address,
            b"GET /files/note.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.ends_with("content"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn traversal_is_rejected() {
        let fixture = fixture().await;
        let response = request(
            fixture.address,
            b"GET /files/../secret HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.contains("400 Bad Request"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn wrong_token_is_unauthorized() {
        let fixture = fixture().await;
        let response = request(
            fixture.address,
            b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n",
        )
        .await;
        assert!(response.contains("401 Unauthorized"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn an_unknown_path_is_not_found() {
        let fixture = fixture().await;
        let response = request(
            fixture.address,
            b"GET /nope HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.contains("404 Not Found"));
        fixture.server.abort();
    }

    #[tokio::test]
    async fn oversized_headers_are_rejected() {
        let fixture = fixture().await;
        let padding = "a".repeat(MAX_HEADER_BYTES + 1024);
        let raw = format!("GET /health HTTP/1.1\r\nX-Fill: {padding}\r\n\r\n");
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(response.contains("431 Too Large"), "got: {response}");
        fixture.server.abort();
    }

    #[tokio::test]
    async fn unsafe_file_names_are_rejected() {
        let fixture = fixture().await;
        for name in [".", "..", ".hidden", "a\0b"] {
            let raw = format!(
                "GET /files/{name} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n"
            );
            let response = request(fixture.address, raw.as_bytes()).await;
            assert!(
                response.contains("400 Bad Request"),
                "{name} was not rejected: {response}"
            );
        }
        fixture.server.abort();
    }

    #[tokio::test]
    async fn oversized_body_is_rejected() {
        let fixture = fixture().await;
        let raw = format!(
            "POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(
            response.contains("413 Payload Too Large"),
            "got: {response}"
        );
        fixture.server.abort();
    }

    /// Boundary units of the two string validators: file names from the
    /// shared contract policy and the `Authorization` header grammar.
    #[test]
    fn safe_name_and_bearer_units() {
        let longest = "a".repeat(255);
        let too_long = "a".repeat(256);
        let wide_longest = "ä".repeat(127);
        let wide_too_long = "ä".repeat(128);
        for name in [
            "a",
            "note.txt",
            "ВМ-1",
            longest.as_str(),
            wide_longest.as_str(),
        ] {
            assert!(is_safe_name(name), "{name:?} should be safe");
        }
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "a/b",
            "a\\b",
            "a\0b",
            "tab\there",
            "newline\nhere",
            too_long.as_str(),
            wide_too_long.as_str(),
        ] {
            assert!(!is_safe_name(name), "{name:?} should be unsafe");
        }

        assert_eq!(
            header_value("Content-Length: 42\r\nHost: x", "content-length"),
            Some("42")
        );
        assert_eq!(header_value("Host: x", "content-length"), None);
        assert_eq!(bearer("Authorization: Bearer secret"), Some("secret"));
        assert_eq!(bearer("authorization: Bearer secret"), Some("secret"));
        assert_eq!(bearer("AUTHORIZATION:Bearer secret"), Some("secret"));
        assert_eq!(
            bearer("Authorization: Bearer secret extra"),
            Some("secret extra")
        );
        assert_eq!(
            bearer("Authorization: Bearer first\r\nAuthorization: Bearer second"),
            Some("first")
        );
        for header in [
            "Authorization: Basic secret",
            "Authorization: bearer secret",
            "Authorization: Bearer",
            "Authorization: Bearer ",
            "X-Authorization: Bearer secret",
            "Host: localhost",
            "",
        ] {
            assert_eq!(bearer(header), None, "{header:?} was accepted");
        }
    }

    #[test]
    fn request_lines_are_validated() {
        assert_eq!(
            parse_request_line("GET /health HTTP/1.1").expect("valid"),
            (String::from("GET"), String::from("/health"))
        );
        for line in [
            "",
            "GET",
            "GET /health",
            "DELETE /health HTTP/1.1",
            "GET health HTTP/1.1",
        ] {
            assert!(
                matches!(
                    parse_request_line(line),
                    Err(BridgeError::InvalidRequest(_))
                ),
                "{line:?} was accepted"
            );
        }
    }
}
