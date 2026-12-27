//! Parsing and formatting of `text/uri-list` drag payloads.
//!
//! Only local `file://` URIs (empty or `localhost` authority) are accepted,
//! percent-escapes are decoded into UTF-8 host paths and the path count is
//! bounded to 64 entries.

/// Maximum accepted URI list size in bytes.
pub const MAX_URI_LIST_BYTES: usize = 256 * 1024;
/// Maximum number of paths accepted from one drag.
pub const MAX_URI_PATHS: usize = 64;

/// Why a URI list was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UriListError {
    /// The payload exceeds [`MAX_URI_LIST_BYTES`].
    TooLarge,
    /// No file URI was present.
    Empty,
    /// More than [`MAX_URI_PATHS`] paths were present.
    TooMany,
    /// A line is not a well-formed supported `file://` URI.
    InvalidLine,
    /// The URI names a remote host instead of the local machine.
    RemoteHost,
    /// A percent escape is truncated or not hexadecimal.
    BadEscape,
    /// The decoded path is not valid UTF-8 or contains a NUL byte.
    InvalidPath,
    /// A path is relative or empty.
    NotAbsolute,
}

/// Parses a `text/uri-list` payload into local absolute host paths.
///
/// Empty lines and `#` comments are skipped per RFC 2483. Every accepted line
/// must be `file:///...` or `file://localhost/...`; query and fragment markers
/// are rejected. The returned list has 1 to [`MAX_URI_PATHS`] unique-order
/// entries.
pub fn parse_uri_list(bytes: &[u8]) -> Result<Vec<String>, UriListError> {
    if bytes.len() > MAX_URI_LIST_BYTES {
        return Err(UriListError::TooLarge);
    }
    let mut paths = Vec::new();
    for raw_line in bytes.split(|byte| *byte == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        if paths.len() >= MAX_URI_PATHS {
            return Err(UriListError::TooMany);
        }
        paths.push(parse_file_uri(line)?);
    }
    if paths.is_empty() {
        return Err(UriListError::Empty);
    }
    Ok(paths)
}

fn parse_file_uri(line: &[u8]) -> Result<String, UriListError> {
    if line.len() < 7 || !line[..7].eq_ignore_ascii_case(b"file://") {
        return Err(UriListError::InvalidLine);
    }
    let rest = &line[7..];
    let Some(slash) = rest.iter().position(|byte| *byte == b'/') else {
        return Err(UriListError::InvalidLine);
    };
    let authority = &rest[..slash];
    let local = authority.is_empty() || authority.eq_ignore_ascii_case(b"localhost");
    if !local {
        return Err(UriListError::RemoteHost);
    }
    let encoded_path = &rest[slash..];
    let decoded = percent_decode(encoded_path)?;
    if decoded.first() != Some(&b'/') {
        return Err(UriListError::NotAbsolute);
    }
    if decoded.contains(&0) {
        return Err(UriListError::InvalidPath);
    }
    String::from_utf8(decoded).map_err(|_| UriListError::InvalidPath)
}

fn percent_decode(input: &[u8]) -> Result<Vec<u8>, UriListError> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        match byte {
            b'%' => {
                let high = *input.get(index + 1).ok_or(UriListError::BadEscape)?;
                let low = *input.get(index + 2).ok_or(UriListError::BadEscape)?;
                let value = hex_value(high).ok_or(UriListError::BadEscape)? * 16
                    + hex_value(low).ok_or(UriListError::BadEscape)?;
                out.push(value);
                index += 3;
            }
            b'?' | b'#' => return Err(UriListError::InvalidLine),
            0..=0x1f | 0x7f => return Err(UriListError::InvalidLine),
            _ => {
                out.push(byte);
                index += 1;
            }
        }
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Formats local absolute paths as a `text/uri-list` payload.
///
/// Each path becomes `file://` plus a percent-encoded path (only unreserved
/// ASCII characters and `/` stay literal) terminated by CRLF. Empty, relative
/// or non-UTF-8 paths are rejected.
pub fn format_uri_list(paths: &[&str]) -> Result<String, UriListError> {
    if paths.is_empty() {
        return Err(UriListError::Empty);
    }
    if paths.len() > MAX_URI_PATHS {
        return Err(UriListError::TooMany);
    }
    let mut out = String::new();
    for path in paths {
        if !path.starts_with('/') {
            return Err(UriListError::NotAbsolute);
        }
        if path.contains('\0') {
            return Err(UriListError::InvalidPath);
        }
        out.push_str("file://");
        for byte in path.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
                out.push(char::from(byte));
            } else {
                out.push('%');
                out.push(hex_digit(byte >> 4));
                out.push(hex_digit(byte & 0x0f));
            }
        }
        out.push_str("\r\n");
        if out.len() > MAX_URI_LIST_BYTES {
            return Err(UriListError::TooLarge);
        }
    }
    Ok(out)
}

fn hex_digit(value: u8) -> char {
    match value {
        0..=9 => char::from(b'0' + value),
        _ => char::from(b'A' + (value - 10)),
    }
}
