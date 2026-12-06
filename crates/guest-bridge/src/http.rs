//! HTTP/1.1 parsing and response primitives for the bridge.
//!
//! Everything here is transport: locating header blocks, parsing the
//! request line, reading headers, Bearer/Basic authorization and writing
//! responses. Route and WebDAV semantics live in [`crate::server`] and
//! [`crate::dav`].

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use reims_core::units::{MONTH_ABBR, civil_from_days};

use crate::BridgeError;

pub(crate) fn find_headers(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}
/// Returns the value of header `name`, case-insensitively.
///
/// Both the bearer token and `Content-Length` are read through this helper so
/// the header grammar lives in one place.
pub(crate) fn header_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}
pub(crate) fn parse_request_line(header: &str) -> Result<(String, String), BridgeError> {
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
pub(crate) async fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), BridgeError> {
    respond_extra(stream, status, content_type, body, &[]).await
}

pub(crate) async fn respond_extra(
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
    // Clients (Finder/mount_webdav above all) only retry with the credentials
    // from the URL when the 401 actually challenges them; without this header
    // the shared folder never mounts.
    if status.starts_with("401") {
        header.push_str("WWW-Authenticate: Basic realm=\"reims-bridge\"\r\n");
    }
    for (name, value) in extra_headers {
        header.push_str(&format!("{name}: {value}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}
pub(crate) fn bearer(header: &str) -> Option<&str> {
    header_value(header, "authorization")?.strip_prefix("Bearer ")
}
/// Decodes standard-alphabet base64, tolerating missing padding.
pub(crate) fn base64_decode(input: &str) -> Option<Vec<u8>> {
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
pub(crate) fn authorized(header: &str, token: &str) -> bool {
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
/// Formats Unix seconds as an IMF-fixdate (`Mon, 05 Jan 2026 12:00:00 GMT`).
pub(crate) fn http_date(unix_seconds: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let seconds = unix_seconds.max(0);
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let (year, month, day) = civil_from_days(days);
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTH_ABBR[(month - 1) as usize],
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}
pub(crate) async fn respond_file(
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
