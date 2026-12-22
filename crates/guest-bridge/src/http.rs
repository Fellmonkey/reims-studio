//! HTTP/1.1 parsing and response primitives for the bridge.
//!
//! Everything here is transport: locating header blocks, parsing the
//! request line, reading headers, Bearer/Basic authorization and writing
//! responses. Route and WebDAV semantics live in [`crate::server`] and
//! [`crate::dav`].

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use reims_core::units::{MONTH_ABBR, base64_decode_lenient, civil_from_days, split_unix};

pub use reims_core::units::base64_encode;

use crate::{BridgeError, REQUEST_TIMEOUT};

/// Finds the end of a header block in `buffer`, resuming at `from`: a caller
/// that grows one buffer read by read passes the offset it already scanned,
/// so a one-byte drip costs one window check per byte instead of rescanning
/// the whole buffer each time (quadratic before). A terminator can start at
/// most three bytes before the previously scanned end, so the caller keeps
/// `from` at `len - 3` after a miss.
pub(crate) fn find_headers_from(buffer: &[u8], from: usize) -> Option<usize> {
    let start = from.min(buffer.len());
    buffer[start..]
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + start)
}
/// Every value of header `name`, case-insensitively, in wire order and
/// trimmed. [`header_value`] keeps only the first; request framing reads all
/// of them so duplicate or conflicting headers are rejected instead of
/// silently trusting the first.
pub(crate) fn header_values<'a>(header: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    header
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}
/// Returns the value of header `name`, case-insensitively.
///
/// Both the bearer token and `Content-Length` are read through this helper so
/// the header grammar lives in one place.
pub(crate) fn header_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header_values(header, name).next()
}
/// The strict `Content-Length` of one request: absent means an empty body.
///
/// The value must be plain ASCII decimal digits: a sign (`+5`), padding,
/// hex or any other spelling is a framing error, not a number to salvage.
/// Repeated `Content-Length` headers are accepted only when every repeat
/// names the same length; conflicting repeats are refused instead of
/// trusting the first (request smuggling).
pub(crate) fn content_length(header: &str) -> Result<usize, String> {
    let mut declared: Option<usize> = None;
    for value in header_values(header, "content-length") {
        let bad = || format!("bad content-length {value:?}");
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(bad());
        }
        let parsed: usize = value.parse().map_err(|_| bad())?;
        match declared {
            Some(previous) if previous != parsed => {
                return Err(format!(
                    "conflicting content-lengths {previous} and {parsed}"
                ));
            }
            Some(_) => {}
            None => declared = Some(parsed),
        }
    }
    Ok(declared.unwrap_or(0))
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
        "GET"
            | "POST"
            | "PUT"
            | "DELETE"
            | "MKCOL"
            | "PROPFIND"
            | "HEAD"
            | "OPTIONS"
            | "LOCK"
            | "UNLOCK"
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
/// Minimum sustained throughput accepted from a client reading a streamed
/// response, in bytes per second.
///
/// A per-write deadline alone lets a client that reads one byte just before
/// every deadline hold a connection slot forever; a total budget that grows
/// with the body at this rate gives a large response all the time it needs
/// while a stalled or trickling one still ends.
const MIN_STREAM_BYTES_PER_SEC: u64 = 64 * 1024;

/// Total time allowed to move `bytes` to a client: the base request
/// deadline plus the time those bytes need at [`MIN_STREAM_BYTES_PER_SEC`].
pub(crate) fn stream_deadline(bytes: u64) -> std::time::Duration {
    REQUEST_TIMEOUT.saturating_add(std::time::Duration::from_secs(
        bytes / MIN_STREAM_BYTES_PER_SEC,
    ))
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
    // One deadline for the whole response, scaled to its size: a fresh
    // deadline per write lets a trickling client hold the slot forever,
    // while a large body that keeps up with the minimum rate is never
    // killed by a single fixed timeout.
    timeout(stream_deadline((header.len() + body.len()) as u64), async {
        stream.write_all(header.as_bytes()).await?;
        for piece in body.chunks(FILE_STREAM_CHUNK_BYTES) {
            stream.write_all(piece).await?;
        }
        stream.flush().await
    })
    .await
    .map_err(|_| BridgeError::Timeout)??;
    Ok(())
}
pub(crate) fn bearer(header: &str) -> Option<&str> {
    header_value(header, "authorization")?.strip_prefix("Bearer ")
}
/// The six-bit value of one standard-alphabet base64 byte.
fn base64_value(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
/// Decodes standard-alphabet base64, tolerating missing padding: the
/// core lenient decoder (see `reims_core::units::base64_decode_lenient`),
/// whose `=`-ignoring and one-character-quantum quirks this wrapper
/// historically spelled inline. The strict clipboard decoder below
/// stays local — it is the only strict spelling.
pub(crate) fn base64_decode(input: &str) -> Option<Vec<u8>> {
    base64_decode_lenient(input.as_bytes())
}
/// Decodes standard-alphabet base64 strictly, for clipboard JSON payloads:
/// the input length must be a multiple of four, padding (`=` up to two) may
/// only appear at the very end, unused trailing bits must be zero, and no
/// whitespace or other characters are tolerated. The empty string decodes
/// to an empty output (an empty clipboard file).
pub(crate) fn base64_decode_strict(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'=' {
            if index < bytes.len() - padding {
                return None;
            }
        } else if base64_value(*byte).is_none() {
            return None;
        }
    }
    // The bits that padding discards must be zero in a canonical encoding.
    let last_data = bytes.len() - padding;
    let trailing_mask = match padding {
        2 => 0b1111,
        1 => 0b11,
        _ => 0,
    };
    if padding > 0 && base64_value(bytes[last_data - 1])? & trailing_mask != 0 {
        return None;
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3 - padding);
    for chunk in bytes.chunks(4) {
        let mut accumulator: u32 = 0;
        for (index, byte) in chunk.iter().enumerate() {
            let bits = if *byte == b'=' {
                0
            } else {
                base64_value(*byte)?
            };
            accumulator |= bits << (18 - 6 * index);
        }
        let packed = accumulator.to_be_bytes();
        output.push(packed[1]);
        if chunk[2] != b'=' {
            output.push(packed[2]);
        }
        if chunk[3] != b'=' {
            output.push(packed[3]);
        }
    }
    Some(output)
}
/// Constant-time byte equality for token comparison: the fold never
/// short-circuits on a mismatching byte, so response timing does not
/// leak how much of a guessed token was right. Length difference is
/// folded in (lengths are not secret here — every legitimate token
/// has the same minted length).
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut accumulator = left.len() ^ right.len();
    let longest = left.len().max(right.len());
    for index in 0..longest {
        let left_byte = left.get(index).copied().unwrap_or(0);
        let right_byte = right.get(index).copied().unwrap_or(0);
        accumulator |= usize::from(left_byte ^ right_byte);
    }
    accumulator == 0
}

/// Accepts the bridge token as a Bearer credential or as the username (or
/// password) of HTTP Basic credentials, which is how the guest's WebDAV
/// client (`mount_webdav` / Finder) presents the shared-folder token.
pub(crate) fn authorized(header: &str, token: &str) -> bool {
    // An empty expected credential authenticates nothing: Basic `Og==`
    // decodes to an empty user and password, which would otherwise match.
    if token.is_empty() {
        return false;
    }
    if bearer(header).is_some_and(|value| constant_time_eq(value.as_bytes(), token.as_bytes())) {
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
    credentials.split_once(':').is_some_and(|(user, password)| {
        constant_time_eq(user.as_bytes(), token.as_bytes())
            || constant_time_eq(password.as_bytes(), token.as_bytes())
    })
}
/// Formats Unix seconds as an IMF-fixdate (`Mon, 05 Jan 2026 12:00:00 GMT`).
pub(crate) fn http_date(unix_seconds: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let seconds = unix_seconds.max(0);
    let (days, day_seconds) = split_unix(u64::try_from(seconds).unwrap_or(0));
    let weekday = WEEKDAYS[usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0)];
    let (year, month, day) = civil_from_days(days);
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTH_ABBR[(month - 1) as usize],
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}
/// Read size for streamed file bodies: 64 KiB keeps syscalls and timeout
/// timers down without holding a large buffer per connection.
const FILE_STREAM_CHUNK_BYTES: usize = 64 * 1024;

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
    #[cfg(test)]
    stream_probe::record(path);
    // Length from the opened handle (never a separate stat, which could
    // disagree with what this file streams): a metadata failure is a real
    // error, not a zero-length response followed by the body anyway.
    let length = file.metadata().await?.len();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    // One deadline for the whole transfer, scaled to the file size: a large
    // download that keeps up with the minimum rate is never killed by a
    // single fixed timeout (the old `tokio::io::copy` under one 10 s timeout
    // did exactly that), while a client that stalls or trickles still
    // cannot pin this task forever.
    timeout(
        stream_deadline((header.len() as u64).saturating_add(length)),
        async {
            stream.write_all(header.as_bytes()).await?;
            if !head_only {
                let mut chunk = [0_u8; FILE_STREAM_CHUNK_BYTES];
                loop {
                    let read = file.read(&mut chunk).await?;
                    if read == 0 {
                        break;
                    }
                    stream.write_all(&chunk[..read]).await?;
                }
            }
            stream.flush().await
        },
    )
    .await
    .map_err(|_| BridgeError::Timeout)??;
    Ok(())
}

/// Test-only record of the files [`respond_file`] streamed, so a route
/// test can assert a download took the streaming path: reading a file to
/// the end and then responding leaves no trace to observe from outside.
#[cfg(test)]
pub(crate) mod stream_probe {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static STREAMED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(crate) fn record(path: &Path) {
        if let Ok(mut streamed) = STREAMED.lock() {
            streamed.push(path.to_path_buf());
        }
    }

    pub(crate) fn contains(path: &Path) -> bool {
        STREAMED
            .lock()
            .is_ok_and(|streamed| streamed.iter().any(|entry| entry == path))
    }
}
