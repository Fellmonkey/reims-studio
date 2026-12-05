//! Authenticated HTTP portal and clipboard sync for the guest.
//!
//! QEMU user networking exposes the host as `10.0.2.2`; the guest agent
//! connects to `http://10.0.2.2:<bridge_port>` with a bearer token. The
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
pub const SLIRP_GATEWAY: &str = "10.0.2.2";
/// Maximum accepted request body for clipboard and file-portal uploads.
pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Maximum accepted WebDAV upload, streamed to disk instead of buffered.
pub const MAX_DAV_BYTES: u64 = 2 * 1024 * 1024 * 1024;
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
    /// TCP port on loopback, reachable from the guest via `10.0.2.2`.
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
    if !matches!(
        method,
        "GET" | "POST" | "PUT" | "DELETE" | "MKCOL" | "PROPFIND" | "HEAD" | "OPTIONS"
    ) {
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
    respond_extra(stream, status, content_type, body, &[]).await
}

async fn respond_extra(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> Result<(), BridgeError> {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        header.push_str(&format!("{name}: {value}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

fn bearer(header: &str) -> Option<&str> {
    header_value(header, "authorization")?.strip_prefix("Bearer ")
}

/// Decodes standard-alphabet base64, tolerating missing padding.
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some(u32::from(byte - b'A')),
            b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|byte| *byte != b'=').collect();
    let mut output = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut accumulator: u32 = 0;
        for (index, byte) in chunk.iter().enumerate() {
            accumulator |= value(*byte)? << (18 - 6 * index);
        }
        let full = chunk.len() == 4;
        output.push((accumulator >> 16) as u8);
        if full || chunk.len() > 2 {
            output.push((accumulator >> 8) as u8);
        }
        if full {
            output.push(accumulator as u8);
        }
    }
    Some(output)
}

/// Accepts the bridge token as a Bearer credential or as the username (or
/// password) of HTTP Basic credentials, which is how the guest's WebDAV
/// client (`mount_webdav` / Finder) presents the shared-folder token.
fn authorized(header: &str, token: &str) -> bool {
    if bearer(header) == Some(token) {
        return true;
    }
    let Some(encoded) =
        header_value(header, "authorization").and_then(|value| value.strip_prefix("Basic "))
    else {
        return false;
    };
    let Some(decoded) = base64_decode(encoded.trim()) else {
        return false;
    };
    let credentials = String::from_utf8_lossy(&decoded);
    credentials
        .split_once(':')
        .is_some_and(|(user, password)| user == token || password == token)
}

fn is_dav_path(target: &str) -> bool {
    let path = target.split('?').next().unwrap_or_default();
    path == "/dav" || path.starts_with("/dav/")
}

fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut output: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes
                .get(index + 1..index + 3)
                .ok_or_else(|| String::from("bad percent escape"))?;
            let text = std::str::from_utf8(hex).map_err(|_| String::from("bad percent escape"))?;
            let byte =
                u8::from_str_radix(text, 16).map_err(|_| String::from("bad percent escape"))?;
            output.push(byte);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn href_escape(segment: &str) -> String {
    let mut escaped = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                escaped.push(char::from(byte));
            }
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}

fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Formats Unix seconds as an IMF-fixdate (`Mon, 05 Jan 2026 12:00:00 GMT`).
fn http_date(unix_seconds: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let seconds = unix_seconds.max(0);
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let (year, month, day) = civil_from_days(days);
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTHS[(month - 1) as usize],
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Resolves a decoded WebDAV relative path inside the share directory.
///
/// Every segment must be a plain component: no traversal, separators, absolute
/// roots or controls, so a request can never escape the shared folder.
fn resolve_share_path(share_dir: &std::path::Path, relative: &str) -> Result<PathBuf, String> {
    let mut resolved = share_dir.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".."
            || segment.contains('\\')
            || segment.contains('\0')
            || segment.chars().any(|character| character < '\u{20}')
        {
            return Err(String::from("unsafe path"));
        }
        resolved.push(segment);
    }
    Ok(resolved)
}

fn dav_href(segments: &[String], is_dir: bool) -> String {
    let mut href = String::from("/dav");
    for segment in segments {
        href.push('/');
        href.push_str(&href_escape(segment));
    }
    if is_dir {
        href.push('/');
    }
    href
}

fn dav_response_xml(href: &str, display_name: &str, metadata: &std::fs::Metadata) -> String {
    let is_dir = metadata.is_dir();
    let mut xml = format!(
        "<D:response><D:href>{}</D:href><D:propstat><D:prop><D:displayname>{}</D:displayname>",
        xml_escape(href),
        xml_escape(display_name)
    );
    if is_dir {
        xml.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
    } else {
        xml.push_str("<D:resourcetype/>");
        xml.push_str(&format!(
            "<D:getcontentlength>{}</D:getcontentlength>",
            metadata.len()
        ));
    }
    if let Ok(modified) = metadata.modified()
        && let Ok(seconds) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        xml.push_str(&format!(
            "<D:getlastmodified>{}</D:getlastmodified>",
            http_date(seconds.as_secs() as i64)
        ));
    }
    xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
    xml
}

async fn respond_file(
    stream: &mut TcpStream,
    path: &std::path::Path,
    head_only: bool,
) -> Result<(), BridgeError> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return respond(stream, "404 Not Found", "text/plain", b"not found").await;
        }
        Err(error) => return Err(error.into()),
    };
    let length = file.metadata().await.map(|meta| meta.len()).unwrap_or(0);
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes()).await?;
    if !head_only {
        tokio::io::copy(&mut file, stream).await?;
    }
    stream.flush().await?;
    Ok(())
}

/// Handles one `/dav` request (everything except PUT, which streams in
/// `handle_connection` before the body is buffered).
async fn dispatch_dav(
    stream: &mut TcpStream,
    state: &State,
    method: &str,
    target: &str,
    header: &str,
) -> Result<(), BridgeError> {
    let path_only = target.split('?').next().unwrap_or_default();
    let relative_raw = path_only.strip_prefix("/dav").unwrap_or_default();
    let relative = match percent_decode(relative_raw) {
        Ok(relative) => relative,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"bad path").await,
    };
    let resolved = match resolve_share_path(&state.share_dir, &relative) {
        Ok(path) => path,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await,
    };
    let segments: Vec<String> = relative
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    tokio::fs::create_dir_all(&state.share_dir).await?;

    match method {
        "OPTIONS" => {
            respond_extra(
                stream,
                "200 OK",
                "text/plain",
                b"",
                &[
                    ("DAV", "1, 2"),
                    ("Allow", "OPTIONS, PROPFIND, GET, HEAD, PUT, DELETE, MKCOL"),
                ],
            )
            .await
        }
        "PROPFIND" => {
            let Ok(metadata) = tokio::fs::metadata(&resolved).await else {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            };
            let depth_zero = header_value(header, "depth").is_some_and(|depth| depth == "0");
            let display_name = segments.last().cloned().unwrap_or_default();
            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV\">",
            );
            xml.push_str(&dav_response_xml(
                &dav_href(&segments, metadata.is_dir()),
                &display_name,
                &metadata,
            ));
            if metadata.is_dir() && !depth_zero {
                let mut entries = Vec::new();
                let mut listing = tokio::fs::read_dir(&resolved).await?;
                while let Some(entry) = listing.next_entry().await? {
                    entries.push(entry);
                }
                entries.sort_by_key(|entry| entry.file_name());
                for entry in entries {
                    let Ok(child_meta) = entry.metadata().await else {
                        continue;
                    };
                    let child_name = entry.file_name().to_string_lossy().into_owned();
                    let mut child_segments = segments.clone();
                    child_segments.push(child_name.clone());
                    xml.push_str(&dav_response_xml(
                        &dav_href(&child_segments, child_meta.is_dir()),
                        &child_name,
                        &child_meta,
                    ));
                }
            }
            xml.push_str("</D:multistatus>");
            respond_extra(
                stream,
                "207 Multi-Status",
                "application/xml; charset=utf-8",
                xml.as_bytes(),
                &[("DAV", "1, 2")],
            )
            .await
        }
        "GET" | "HEAD" => {
            let Ok(metadata) = tokio::fs::metadata(&resolved).await else {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            };
            if metadata.is_dir() {
                return respond(
                    stream,
                    "405 Method Not Allowed",
                    "text/plain",
                    b"directory listing is PROPFIND only",
                )
                .await;
            }
            respond_file(stream, &resolved, method == "HEAD").await
        }
        "MKCOL" => {
            if resolved.is_file() {
                return respond(
                    stream,
                    "405 Method Not Allowed",
                    "text/plain",
                    b"a file exists there",
                )
                .await;
            }
            tokio::fs::create_dir_all(&resolved).await?;
            respond(stream, "201 Created", "text/plain", b"").await
        }
        "DELETE" => {
            let Ok(metadata) = tokio::fs::metadata(&resolved).await else {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            };
            if segments.is_empty() {
                return respond(
                    stream,
                    "403 Forbidden",
                    "text/plain",
                    b"cannot delete the share root",
                )
                .await;
            }
            if metadata.is_dir() {
                tokio::fs::remove_dir_all(&resolved).await?;
            } else {
                tokio::fs::remove_file(&resolved).await?;
            }
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        _ => {
            respond(
                stream,
                "501 Not Implemented",
                "text/plain",
                b"not supported",
            )
            .await
        }
    }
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

/// Streams one WebDAV PUT body to a temporary file, then renames it into
/// place, so a failed upload never leaves a partial file at the destination.
async fn handle_dav_put(
    stream: &mut TcpStream,
    state: &State,
    header: &str,
    target: &str,
    content_length: usize,
    initial: Vec<u8>,
) -> Result<(), BridgeError> {
    if !authorized(header, &state.token) {
        return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
    }
    let path_only = target.split('?').next().unwrap_or_default();
    let relative_raw = path_only.strip_prefix("/dav").unwrap_or_default();
    let relative = match percent_decode(relative_raw) {
        Ok(relative) => relative,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"bad path").await,
    };
    if relative.trim_matches('/').is_empty() {
        return respond(
            stream,
            "405 Method Not Allowed",
            "text/plain",
            b"cannot PUT the share root",
        )
        .await;
    }
    let resolved = match resolve_share_path(&state.share_dir, &relative) {
        Ok(path) => path,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await,
    };
    if (content_length as u64) > MAX_DAV_BYTES {
        return respond(
            stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await;
    }
    if resolved.is_dir() {
        return respond(
            stream,
            "405 Method Not Allowed",
            "text/plain",
            b"a directory exists there",
        )
        .await;
    }
    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let existed = resolved.exists();
    let tmp = PathBuf::from(format!("{}.part", resolved.to_string_lossy()));
    let _ = tokio::fs::remove_file(&tmp).await;
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut written: u64 = 0;
    let first = &initial[..initial.len().min(content_length)];
    file.write_all(first).await?;
    written += first.len() as u64;
    let mut chunk = [0_u8; 8192];
    let mut truncated = false;
    while (written as usize) < content_length {
        let read = timeout(REQUEST_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| BridgeError::Timeout)??;
        if read == 0 {
            truncated = true;
            break;
        }
        let take = read.min(content_length - written as usize);
        file.write_all(&chunk[..take]).await?;
        written += take as u64;
        if written > MAX_DAV_BYTES {
            break;
        }
    }
    if truncated {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp).await;
        return respond(stream, "400 Bad Request", "text/plain", b"truncated body").await;
    }
    if written > MAX_DAV_BYTES {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp).await;
        return respond(
            stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await;
    }
    file.flush().await?;
    drop(file);
    if existed {
        tokio::fs::remove_file(&resolved).await?;
    }
    tokio::fs::rename(&tmp, &resolved).await?;
    respond(
        stream,
        if existed {
            "204 No Content"
        } else {
            "201 Created"
        },
        "text/plain",
        b"",
    )
    .await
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
        assert_eq!(
            parse_request_line("PROPFIND /dav/ HTTP/1.1").expect("valid"),
            (String::from("PROPFIND"), String::from("/dav/"))
        );
        for line in ["", "GET", "GET /health", "GET health HTTP/1.1"] {
            assert!(
                matches!(
                    parse_request_line(line),
                    Err(BridgeError::InvalidRequest(_))
                ),
                "{line:?} was accepted"
            );
        }
    }

    #[tokio::test]
    async fn dav_propfind_lists_the_share_root() {
        let fixture = fixture().await;
        tokio::fs::create_dir_all(fixture.share.join("docs"))
            .await
            .expect("docs dir");
        tokio::fs::write(fixture.share.join("docs/note.txt"), b"hello dav")
            .await
            .expect("note");
        let response = request(
            fixture.address,
            b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 1\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        assert!(response.contains("207 Multi-Status"), "got: {response}");
        assert!(response.contains("/dav/docs/"), "got: {response}");
        assert!(response.contains("<D:collection/>"), "got: {response}");

        let response = request(
            fixture.address,
            b"PROPFIND /dav/docs/note.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 0\r\n\r\n",
        )
        .await;
        assert!(
            response.contains("<D:getcontentlength>9</D:getcontentlength>"),
            "got: {response}"
        );
        assert!(response.contains("GMT"), "got: {response}");
        fixture.server.abort();
    }

    #[tokio::test]
    async fn dav_put_get_delete_round_trips_with_basic_auth() {
        let fixture = fixture().await;
        // base64("secret:") == "c2VjcmV0Og=="; the guest WebDAV client sends
        // the bridge token as the Basic username.
        let put = b"PUT /dav/incoming/hello.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic c2VjcmV0Og==\r\nContent-Length: 5\r\n\r\nworld";
        let response = request(fixture.address, put).await;
        assert!(response.contains("201 Created"), "got: {response}");
        assert_eq!(
            tokio::fs::read(fixture.share.join("incoming/hello.txt"))
                .await
                .expect("uploaded"),
            b"world"
        );

        let response = request(
            fixture.address,
            b"GET /dav/incoming/hello.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.ends_with("world"), "got: {response}");

        let response = request(
            fixture.address,
            b"DELETE /dav/incoming/hello.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.contains("204 No Content"), "got: {response}");
        assert!(!fixture.share.join("incoming/hello.txt").exists());
        fixture.server.abort();
    }

    #[tokio::test]
    async fn dav_requires_auth_and_rejects_traversal() {
        let fixture = fixture().await;
        let response = request(
            fixture.address,
            b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(response.contains("401 Unauthorized"), "got: {response}");

        let response = request(
            fixture.address,
            b"GET /dav/../secret HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.contains("400 Bad Request"), "got: {response}");

        let response = request(
            fixture.address,
            b"GET /dav/%2e%2e/secret HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.contains("400 Bad Request"), "got: {response}");

        let response = request(
            fixture.address,
            b"OPTIONS /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
        )
        .await;
        assert!(response.contains("200 OK"), "got: {response}");
        assert!(response.contains("DAV: 1, 2"), "got: {response}");
        fixture.server.abort();
    }

    #[test]
    fn http_dates_and_basic_auth_units() {
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(1_700_000_000), "Tue, 14 Nov 2023 22:13:20 GMT");
        assert!(authorized("Authorization: Basic c2VjcmV0Og==", "secret"));
        assert!(authorized("Authorization: Bearer secret", "secret"));
        assert!(!authorized("Authorization: Basic c2VjcmV0Og==", "other"));
        assert_eq!(base64_decode("YWI=").expect("decode"), b"ab");
        assert_eq!(base64_decode("YWI").expect("decode"), b"ab");
    }
}
