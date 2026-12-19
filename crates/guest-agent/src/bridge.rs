//! Minimal guest-side bridge client and the clipboard exchange
//! functions the phase-1 spike exercises.
//!
//! One request per TCP connection (the bridge answers with
//! `Connection: close` and a `Content-Length` body), mirroring the
//! shell agent's curl calls. Only the endpoints the spike needs are
//! implemented: longpoll/immediate meta, ack get/post, clipboard
//! file/image downloads, typed text and raw image guest uploads,
//! the `/files` portal upload and `/clipboard/from-files`
//! registration. Phase 2 grows this into the full agent loop.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::agent::guest_clip_name_ok;
use crate::{Pasteboard, PasteboardError, has_png_signature};

/// Overall per-request budget (a 128 MiB download on a good link is
/// far under this; the server-side request timeout is 10 s per read
/// chunk).
const REQUEST_BUDGET: Duration = Duration::from_secs(120);

/// Connect timeout of the retrying/`bridge_download_bg` shell helpers
/// (`--connect-timeout 3`), also the long-transfer budget's connect leg.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Connect timeout of the shell `*_fast` helpers (`--connect-timeout 2`).
const FAST_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Total deadline of the shell `*_fast` helpers (`--max-time 3`).
const FAST_TOTAL_TIMEOUT: Duration = Duration::from_secs(3);
/// Total deadline of the retrying POST helpers (`--max-time 10`).
const RETRY_TOTAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Total attempts of the retrying POST helpers (`--retry 2`).
const RETRY_ATTEMPTS: u32 = 3;
/// Total deadline of the background transfers (`bridge_download_bg` /
/// `bridge_post_file_bg`'s 120 s `--max-time` for large bodies).
const DOWNLOAD_MAX_TIME: Duration = Duration::from_secs(120);
/// Poll cadence of the shell `transfer_wait_bg` loop: the overlay
/// state is republished and the cancel token re-checked on this tick.
const TRANSFER_POLL: Duration = Duration::from_millis(250);
/// Body chunk size of a streaming download.
const DOWNLOAD_CHUNK: usize = 16 * 1024;
/// Body chunk size of a streaming upload.
const UPLOAD_CHUNK: usize = 64 * 1024;
/// Header blocks larger than this are refused as bad responses (the
/// bridge's own header cap).
const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;

/// Header carrying the guest upload-batch id on `/files` portal POSTs:
/// the bridge stores those uploads under `.portal-uploads/<id>/` inside
/// the share (isolated per batch; the name outside stays the original
/// basename) and the matching `/clipboard/from-files` registration —
/// whose `id=` line carries the same batch id — reads them back from
/// there. Header absent: legacy flat portal storage. Spelled exactly
/// like the bridge's own constant (`x-reims-upload-id`); the bridge
/// reads it case-insensitively either way.
pub const PORTAL_UPLOAD_ID_HEADER: &str = "x-reims-upload-id";

/// The macOS collision name for `base` at collision `counter` (0-based:
/// 0 is the name itself, 1 is `name copy.ext`, 2 is `name copy 2.ext`,
/// …), with the suffix inserted before the final extension — the same
/// convention the guest's Finder delivery uses.
pub(crate) fn macos_copy_name(base: &str, counter: u32) -> String {
    if counter == 0 {
        return base.to_owned();
    }
    let path = Path::new(base);
    let stem = path.file_stem().map_or_else(
        || base.to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let extension = path
        .extension()
        .map_or_else(String::new, |ext| format!(".{}", ext.to_string_lossy()));
    if counter == 1 {
        format!("{stem} copy{extension}")
    } else {
        format!("{stem} copy {counter}{extension}")
    }
}

/// The first name for `base` not in `used` (the name itself, then the
/// macOS ` copy` sequence), recorded into `used`.
pub(crate) fn unique_macos_name(base: &str, used: &mut Vec<String>) -> String {
    let mut counter = 0u32;
    let mut candidate = macos_copy_name(base, counter);
    while used.contains(&candidate) {
        counter = counter.saturating_add(1);
        candidate = macos_copy_name(base, counter);
    }
    used.push(candidate.clone());
    candidate
}

/// One file entry of a `files` clipboard payload as advertised by the
/// meta endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileMetaWire {
    /// Safe basename.
    pub name: String,
    /// Byte length of the file bytes behind `/clipboard/bytes/...`.
    pub size: u64,
}

/// Wire shape of the clipboard meta the guest consumes (the line
/// form of `GET /clipboard/meta` and the JSON form of
/// `GET /clipboard.json` carry the same fields).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ClipboardMetaWire {
    /// Payload kind: `text`, `files` or `image`.
    pub kind: String,
    /// Monotonic payload id assigned by the bridge.
    pub id: u64,
    /// Present for `text`.
    #[serde(default)]
    pub text: Option<String>,
    /// Present for `files`.
    #[serde(default)]
    pub files: Vec<FileMetaWire>,
    /// Present for `image`: PNG byte length.
    #[serde(default)]
    pub size: Option<u64>,
    /// Present for `image`: always `image/png` today.
    #[serde(default)]
    pub mime: Option<String>,
    /// How the payload reached the host clipboard (`drag` for a host
    /// drop onto the guest window, `copy` for a clipboard capture),
    /// as named by the poster. Additive: absent from metas written
    /// by older bridges, which then journal without a method chip.
    /// Kept as the raw wire spelling (the journal normalizes the
    /// legacy `drop` alias).
    #[serde(default)]
    pub method: Option<String>,
}

/// The `X-Clip-Policy` header value parsed into fields
/// (`enabled=1;dir=bidirectional;text=1;files=1;images=1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyHeader {
    /// Master switch bit.
    pub enabled: bool,
    /// Direction spelling (`bidirectional`, `host_to_guest`, ...).
    pub direction: String,
    /// Text sync bit.
    pub text: bool,
    /// Files sync bit.
    pub files: bool,
    /// Images sync bit.
    pub images: bool,
    /// The header value as received.
    pub raw: String,
}

impl PolicyHeader {
    /// Parses one header value; `None` when the `enabled=` or `dir=`
    /// field is missing (other bits then read as off semantically,
    /// but a header without the two anchor fields is not this
    /// policy).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut enabled = None;
        let mut direction = None;
        let mut text = false;
        let mut files = false;
        let mut images = false;
        for part in raw.split(';') {
            let Some((key, value)) = part.trim().split_once('=') else {
                continue;
            };
            match key.trim() {
                "enabled" => enabled = Some(value.trim() == "1"),
                "dir" => direction = Some(value.trim().to_owned()),
                "text" => text = value.trim() == "1",
                "files" => files = value.trim() == "1",
                "images" => images = value.trim() == "1",
                _ => {}
            }
        }
        Some(Self {
            enabled: enabled?,
            direction: direction?,
            text,
            files,
            images,
            raw: raw.to_owned(),
        })
    }
}

/// The result of one meta longpoll: `unchanged` answers the bridge's
/// `304` (no meta), otherwise `meta` carries the current payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaResponse {
    /// HTTP status of the longpoll answer (200, 304 or — on
    /// [`BridgeClient::longpoll_meta_full`] — 503).
    pub status: u16,
    /// True on a `304 Not Modified` answer.
    pub unchanged: bool,
    /// The current payload meta on a `200` answer.
    pub meta: Option<ClipboardMetaWire>,
    /// The parsed `X-Clip-Policy` header, when present.
    pub policy: Option<PolicyHeader>,
}

/// The outcome of one streaming transfer (`download_to_file`,
/// `post_file_streaming`, `post_bytes_streaming`): the byte count
/// moved (downloaded into the `.part`, or sent), and whether the
/// overlay cancel token interrupted it — the shell `transfer_wait_bg`
/// return-code shapes (0 completed, 2 cancelled).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferOutcome {
    /// The transfer ran to completion; `bytes` is the body size.
    Completed {
        /// Bytes downloaded or sent.
        bytes: u64,
    },
    /// The cancel token fired mid-transfer and the exchange was
    /// aborted; `bytes` is what had moved by then.
    Cancelled {
        /// Bytes downloaded or sent before the cancel.
        bytes: u64,
    },
}

/// Guest-side exchange bookkeeping (the in-memory form of the shell
/// agent's `host_last_id` file).
#[derive(Debug, Clone, Default)]
pub struct GuestExchangeState {
    /// Last payload id applied from the host (or recorded after a
    /// guest upload): the echo-suppression marker and the next
    /// longpoll's `since`.
    pub host_last_id: u64,
}

/// What one successful `poll_and_apply` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// A host payload was applied to the pasteboard and acked.
    Applied {
        /// The applied payload id.
        id: u64,
    },
}

/// Failures of the bridge exchange.
#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    /// The HTTP request itself failed (connect/read/write).
    #[error("bridge request failed: {0}")]
    Io(#[from] std::io::Error),
    /// The request exceeded the client budget.
    #[error("bridge request timed out")]
    Timeout,
    /// The bridge answered a non-success status.
    #[error("bridge returned HTTP {status}: {body}")]
    Status {
        /// HTTP status code.
        status: u16,
        /// Response body as lossy text.
        body: String,
    },
    /// A success response did not parse as the expected wire shape.
    #[error("unexpected bridge response: {0}")]
    BadResponse(String),
    /// Downloaded bytes do not match the size the meta advertised;
    /// the payload is refused wholesale (no pasteboard write, no
    /// ack).
    #[error("size mismatch for {name}: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        /// File (or `image`) whose size mismatched.
        name: String,
        /// Advertised byte count.
        expected: u64,
        /// Downloaded byte count.
        actual: u64,
    },
    /// The pasteboard side of the exchange failed.
    #[error("pasteboard: {0}")]
    Pasteboard(#[from] PasteboardError),
}

impl ExchangeError {
    /// The HTTP status behind a [`ExchangeError::Status`], if any.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            Self::Io(_)
            | Self::Timeout
            | Self::BadResponse(_)
            | Self::SizeMismatch { .. }
            | Self::Pasteboard(_) => None,
        }
    }
}

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn ensure_success(&self) -> Result<(), ExchangeError> {
        if (200..300).contains(&self.status) {
            Ok(())
        } else {
            Err(ExchangeError::Status {
                status: self.status,
                body: String::from_utf8_lossy(&self.body).trim().to_owned(),
            })
        }
    }
}

/// Splits one raw bridge response into status, headers and body
/// (the bridge always sends `Content-Length` and closes). Takes the
/// buffer by value: the body is carved out of the same allocation by
/// shifting the header prefix away, so a large body is never copied
/// into a second buffer.
fn parse_response(mut raw: Vec<u8>) -> Result<HttpResponse, ExchangeError> {
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| ExchangeError::BadResponse(String::from("response without headers")))?;
    let (status, headers) = {
        let header = String::from_utf8_lossy(&raw[..header_end]);
        let mut lines = header.lines();
        let status_line = lines.next().unwrap_or_default();
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| ExchangeError::BadResponse(format!("bad status line: {status_line}")))?;
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
            .collect();
        (status, headers)
    };
    let body_start = header_end + 4;
    let body_len = raw.len() - body_start;
    raw.copy_within(body_start.., 0);
    raw.truncate(body_len);
    Ok(HttpResponse {
        status,
        headers,
        body: raw,
    })
}

/// Appends one read chunk to a buffered upload answer, refusing the
/// chunk that would push it past [`MAX_RESPONSE_HEADER_BYTES`]: the
/// answer is a status line plus headers (at most a tiny body), never a
/// payload, so anything larger is a misbehaving peer rather than a
/// transfer to buffer. `reserve_exact` keeps the vector's capacity at
/// its length, so the buffer can never report more than the cap.
fn push_response_chunk(raw: &mut Vec<u8>, chunk: &[u8]) -> Result<(), ExchangeError> {
    if raw.len().saturating_add(chunk.len()) > MAX_RESPONSE_HEADER_BYTES {
        return Err(ExchangeError::BadResponse(format!(
            "upload response exceeds {MAX_RESPONSE_HEADER_BYTES} bytes"
        )));
    }
    raw.reserve_exact(chunk.len());
    raw.extend_from_slice(chunk);
    Ok(())
}

/// Percent-encodes one URL path segment: RFC 3986 unreserved bytes
/// pass through, everything else (spaces, UTF-8 continuation bytes,
/// `+`, `/`) becomes uppercase `%XX` — byte-identical to the
/// bridge's own segment encoder, which the `/files` portal and the
/// clipboard-bytes route decode.
#[must_use]
pub fn percent_encode_segment(segment: &str) -> String {
    let mut escaped = String::with_capacity(segment.len());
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

/// Percent-encodes a relative path for a DAV URL the way the shell
/// `url_encode_path` does: unreserved bytes (`A-Za-z0-9-._~`) and the
/// `/` separators pass through, everything else becomes uppercase
/// `%XX` byte-wise (UTF-8 continuation bytes included).
#[must_use]
pub fn percent_encode_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                encoded.push(char::from(byte));
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Parses an HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`, the
/// `getlastmodified` spelling the bridge emits and the shell parses
/// with `date -j -f "%a, %d %b %Y %H:%M:%S GMT"`) into epoch seconds.
/// The weekday token is not validated (the shell's date parse reads
/// it structurally only); any malformed field reads as `None`.
#[must_use]
pub fn parse_http_date_epoch(text: &str) -> Option<u64> {
    let mut fields = text.split_whitespace();
    let _weekday = fields.next()?;
    let day: u32 = fields.next()?.parse().ok()?;
    let month_name = fields.next()?;
    let month: u32 = match month_name {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = fields.next()?.parse().ok()?;
    let time = fields.next()?;
    let _gmt = fields.next()?;
    let mut time_parts = time.split(':');
    let hour: u32 = time_parts.next()?.parse().ok()?;
    let minute: u32 = time_parts.next()?.parse().ok()?;
    let second: u32 = time_parts.next()?.parse().ok()?;
    if time_parts.next().is_some()
        || day == 0
        || day > 31
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm), proleptic
    // Gregorian calendar, days since 1970-01-01.
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = if shifted_year >= 0 {
        shifted_year
    } else {
        shifted_year - 399
    } / 400;
    let year_of_era = shifted_year - era * 400;
    let month_prime = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let epoch =
        days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
    u64::try_from(epoch).ok()
}

/// Verifies downloaded bytes against the meta-advertised size.
pub fn verify_size(name: &str, expected: u64, actual: usize) -> Result<(), ExchangeError> {
    let actual = u64::try_from(actual).unwrap_or(u64::MAX);
    if actual == expected {
        Ok(())
    } else {
        Err(ExchangeError::SizeMismatch {
            name: name.to_owned(),
            expected,
            actual,
        })
    }
}

/// Parses one `GET /clipboard/meta` line-form body (`kind=`, `id=`,
/// then `name=`/`size=` pairs for files or one `size=` for image).
fn parse_meta_body(body: &[u8]) -> Result<ClipboardMetaWire, ExchangeError> {
    let text = String::from_utf8_lossy(body);
    let bad = |what: &str| ExchangeError::BadResponse(format!("bad meta body: {what}"));
    let mut kind: Option<String> = None;
    let mut id: Option<u64> = None;
    let mut files: Vec<FileMetaWire> = Vec::new();
    let mut pending_name: Option<String> = None;
    let mut image_size: Option<u64> = None;
    let mut method: Option<String> = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            return Err(bad("line without ="));
        };
        match key {
            "kind" => kind = Some(value.to_owned()),
            "id" => {
                id = Some(value.parse::<u64>().map_err(|_| bad("unparseable id"))?);
            }
            // Additive poster-named transfer method (`drag`/`copy`);
            // unknown keys keep being skipped for older bridges.
            "method" => method = Some(value.trim().to_owned()),
            "name" => {
                if pending_name.is_some() {
                    return Err(bad("file name without size"));
                }
                pending_name = Some(value.to_owned());
            }
            "size" => {
                let size = value.parse::<u64>().map_err(|_| bad("unparseable size"))?;
                match pending_name.take() {
                    Some(name) => files.push(FileMetaWire { name, size }),
                    None => image_size = Some(size),
                }
            }
            _ => {}
        }
    }
    if pending_name.is_some() {
        return Err(bad("file name without size"));
    }
    Ok(ClipboardMetaWire {
        kind: kind.ok_or_else(|| bad("missing kind"))?,
        id: id.ok_or_else(|| bad("missing id"))?,
        text: None,
        files,
        size: image_size,
        mime: None,
        method,
    })
}

/// The `/clipboard/from-files` registration body shared by both
/// registration calls: the `id=` line (the requested payload id for
/// wire compatibility; the bridge assigns the real id) followed by
/// one `name=` line per portal file, in order.
fn from_files_body(id: u64, names: &[String]) -> String {
    let mut body = format!("id={id}\n");
    for name in names {
        body.push_str(&format!("name={name}\n"));
    }
    body
}

/// Which failures [`BridgeClient::request_retrying`] re-attempts:
/// the shell retrying posters split into retry-everything helpers
/// and the paste signal, which retries only its transient set
/// (transport failures and the bridge's 504).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryClass {
    /// Every failure retries (the `bridge_post_stdin` /
    /// `bridge_download` posters).
    All,
    /// Only transport failures (`Io`/`Timeout`) and HTTP 504 retry
    /// (the paste signal: 504 is "held, never confirmed"; any other
    /// status is a definitive answer).
    TransientAnd504,
}

impl RetryClass {
    fn accepts(self, error: &ExchangeError) -> bool {
        match self {
            Self::All => true,
            Self::TransientAnd504 => {
                matches!(error, ExchangeError::Io(_) | ExchangeError::Timeout)
                    || matches!(error, ExchangeError::Status { status: 504, .. })
            }
        }
    }
}

/// A minimal bridge client: one authenticated HTTP/1.1 request per
/// connection against `authority` (a `host:port` such as
/// `10.0.2.2:8080` in the guest, `127.0.0.1:<port>` in tests).
#[derive(Debug, Clone)]
pub struct BridgeClient {
    authority: String,
    token: String,
}

impl BridgeClient {
    /// Creates a client for `authority` (`host:port`) and the bridge
    /// bearer `token`.
    #[must_use]
    pub fn new(authority: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            authority: authority.into(),
            token: token.into(),
        }
    }

    /// Creates a client for a loopback `addr` (tests and fixtures).
    #[must_use]
    pub fn loopback(addr: SocketAddr, token: impl Into<String>) -> Self {
        Self::new(addr.to_string(), token)
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        extra_headers: &[(&str, &str)],
    ) -> Result<HttpResponse, ExchangeError> {
        self.request_timed(
            method,
            path,
            body,
            extra_headers,
            CONNECT_TIMEOUT,
            REQUEST_BUDGET,
        )
        .await
    }

    /// The request head shared by every exchange site (the one
    /// connection-per-request wire shape): request line, the two
    /// stamped headers, `Content-Length`, close, any extra headers,
    /// and the blank line that ends the head. Body bytes follow
    /// separately for buffered posts; streaming senders write the
    /// file/memory body right after the head.
    fn request_head(
        &self,
        method: &str,
        path: &str,
        content_len: u64,
        extra_headers: &[(&str, &str)],
    ) -> String {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Length: {content_len}\r\nConnection: close\r\n",
            self.token
        );
        for (name, value) in extra_headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        head
    }

    /// One request with the shell helpers' connect/total timeout split:
    /// `connect_timeout` bounds only the TCP connect, `total_timeout`
    /// bounds the whole exchange (connect included).
    async fn request_timed(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        extra_headers: &[(&str, &str)],
        connect_timeout: Duration,
        total_timeout: Duration,
    ) -> Result<HttpResponse, ExchangeError> {
        let body_len = u64::try_from(body.len()).unwrap_or(u64::MAX);
        let mut raw = self
            .request_head(method, path, body_len, extra_headers)
            .into_bytes();
        raw.extend_from_slice(body);
        let authority = self.authority.clone();
        let exchange = async {
            let mut stream = match timeout(connect_timeout, TcpStream::connect(&authority)).await {
                Ok(result) => result?,
                Err(_) => return Err(ExchangeError::Timeout),
            };
            stream.write_all(&raw).await?;
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await?;
            Ok::<Vec<u8>, ExchangeError>(response)
        };
        let raw_response = timeout(total_timeout, exchange)
            .await
            .map_err(|_| ExchangeError::Timeout)??;
        parse_response(raw_response)
    }

    /// The raw foreground meta longpoll, with the shell
    /// `bridge_longpoll_meta` timeouts (connect 2 s, total
    /// `wait + 5` s), so the bridge-side wait always expires first.
    async fn longpoll_http(
        &self,
        since: u64,
        wait_secs: u64,
    ) -> Result<HttpResponse, ExchangeError> {
        let path = format!("/clipboard/meta?since={since}&wait={wait_secs}");
        let total = Duration::from_secs(wait_secs).saturating_add(Duration::from_secs(5));
        self.request_timed("GET", &path, b"", &[], FAST_CONNECT_TIMEOUT, total)
            .await
    }

    /// Maps one longpoll HTTP answer to a [`MetaResponse`]. `503`
    /// (policy disabled, still carrying the `X-Clip-Policy` header) is
    /// a successful mapping only when `allow_disabled` is set — the
    /// agent tick consumes the policy and the status itself; the spike
    /// exchange API keeps surfacing it as an error status.
    fn meta_from_response(
        response: HttpResponse,
        allow_disabled: bool,
    ) -> Result<MetaResponse, ExchangeError> {
        let policy = response
            .header("x-clip-policy")
            .and_then(PolicyHeader::parse);
        match response.status {
            304 => Ok(MetaResponse {
                status: response.status,
                unchanged: true,
                meta: None,
                policy,
            }),
            200 => Ok(MetaResponse {
                status: response.status,
                unchanged: false,
                meta: Some(parse_meta_body(&response.body)?),
                policy,
            }),
            503 if allow_disabled => Ok(MetaResponse {
                status: response.status,
                unchanged: false,
                meta: None,
                policy,
            }),
            _ => Err(ExchangeError::Status {
                status: response.status,
                body: String::from_utf8_lossy(&response.body).trim().to_owned(),
            }),
        }
    }

    /// One meta longpoll (`GET /clipboard/meta?since=&wait=`): `304`
    /// maps to `unchanged`, `200` parses the line-form meta, and any
    /// other status (503 disabled, 400 bad query) is a
    /// [`ExchangeError::Status`].
    pub async fn longpoll_meta(
        &self,
        since: u64,
        wait_secs: u64,
    ) -> Result<MetaResponse, ExchangeError> {
        let response = self.longpoll_http(since, wait_secs).await?;
        Self::meta_from_response(response, false)
    }

    /// The agent tick's longpoll: like [`Self::longpoll_meta`], but a
    /// policy-disabled `503` also maps to a [`MetaResponse`] (status
    /// 503, parsed policy, no meta) instead of an error, mirroring the
    /// shell loop which reads the policy header and the status code on
    /// every answer. Transport failures and other statuses stay
    /// [`ExchangeError`]s (their [`ExchangeError::status`] carries the
    /// HTTP code when there is one).
    pub async fn longpoll_meta_full(
        &self,
        since: u64,
        wait_secs: u64,
    ) -> Result<MetaResponse, ExchangeError> {
        let response = self.longpoll_http(since, wait_secs).await?;
        Self::meta_from_response(response, true)
    }

    /// The immediate meta read (`GET /clipboard/meta`, no query):
    /// the current payload's meta, whatever its id.
    pub async fn fetch_meta(&self) -> Result<ClipboardMetaWire, ExchangeError> {
        let response = self.request("GET", "/clipboard/meta", b"", &[]).await?;
        response.ensure_success()?;
        parse_meta_body(&response.body)
    }

    /// Records `id` as applied (`POST /clipboard/ack`), on the shell
    /// fast poster (`bridge_post_stdin_fast`: connect 2 s, max 3 s).
    pub async fn ack(&self, id: u64) -> Result<(), ExchangeError> {
        let response = self
            .request_timed(
                "POST",
                "/clipboard/ack",
                id.to_string().as_bytes(),
                &[],
                FAST_CONNECT_TIMEOUT,
                FAST_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()
    }

    /// The legacy plaintext mirror (`GET /clipboard`): the current
    /// text payload as plain text (empty for files/image payloads and
    /// the never-set slot), on the shell fast getter (connect 2 s,
    /// max 3 s).
    pub async fn get_clipboard_text(&self) -> Result<String, ExchangeError> {
        let response = self
            .request_timed(
                "GET",
                "/clipboard",
                b"",
                &[],
                FAST_CONNECT_TIMEOUT,
                FAST_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()?;
        Ok(String::from_utf8_lossy(&response.body).into_owned())
    }

    /// Posts legacy plaintext guest-to-host (`POST /clipboard`, raw
    /// bytes — not the typed JSON form of [`Self::post_text`]), on the
    /// shell fast poster (connect 2 s, max 3 s).
    pub async fn post_legacy_text(&self, text: &str) -> Result<(), ExchangeError> {
        let response = self
            .request_timed(
                "POST",
                "/clipboard",
                text.as_bytes(),
                &[],
                FAST_CONNECT_TIMEOUT,
                FAST_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()
    }

    /// One request behind the shell retrying helpers (`bridge_post_stdin`
    /// shape: connect 3 s, max 10 s per attempt, 3 attempts with a 1 s
    /// pause between them), returning the first success response. A
    /// failure — transport error or non-2xx status — retries exactly
    /// when `retry` accepts it (see [`RetryClass`]) and returns at
    /// once otherwise; the final failure is the last attempt's error.
    async fn request_retrying(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        extra_headers: &[(&str, &str)],
        retry: RetryClass,
    ) -> Result<HttpResponse, ExchangeError> {
        let mut last_error = ExchangeError::Timeout;
        for attempt in 0..RETRY_ATTEMPTS {
            let failure = match self
                .request_timed(
                    method,
                    path,
                    body,
                    extra_headers,
                    CONNECT_TIMEOUT,
                    RETRY_TOTAL_TIMEOUT,
                )
                .await
            {
                Ok(response) => match response.ensure_success() {
                    Ok(()) => return Ok(response),
                    Err(error) => error,
                },
                Err(error) => error,
            };
            if !retry.accepts(&failure) {
                return Err(failure);
            }
            last_error = failure;
            if attempt + 1 < RETRY_ATTEMPTS {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        Err(last_error)
    }

    /// Posts one guest network report (`POST /network`) with the shell
    /// retrying poster's classification (`bridge_post_stdin`:
    /// connect 3 s, max 10 s per attempt, 3 attempts total with a 1 s
    /// pause between them).
    pub async fn post_network(&self, report: &str) -> Result<(), ExchangeError> {
        self.request_retrying("POST", "/network", report.as_bytes(), &[], RetryClass::All)
            .await?;
        Ok(())
    }

    /// Forwards one raw DNS wire query to the host bridge
    /// (`POST /dns-query`, `application/dns-message` both ways) and
    /// returns the raw wire answer: the DNS proxy's upstream leg
    /// (see [`crate::dns_proxy`]). The exchange budget is the proxy's
    /// 5 s upstream timeout (connect 2 s, total 5 s); any non-2xx —
    /// 403 DNS off, 503 no resolver — surfaces as a status error the
    /// proxy answers locally with SERVFAIL.
    pub async fn post_dns_query(&self, query: &[u8]) -> Result<Vec<u8>, ExchangeError> {
        let response = self
            .request_timed(
                "POST",
                "/dns-query",
                query,
                &[
                    ("Content-Type", "application/dns-message"),
                    ("Accept", "application/dns-message"),
                ],
                FAST_CONNECT_TIMEOUT,
                Duration::from_secs(5),
            )
            .await?;
        response.ensure_success()?;
        Ok(response.body)
    }

    /// Posts one active-window report (`POST /active-window`): the
    /// frontmost identity object or one wingeom JSON window-list
    /// line, on the shell fast poster's classification
    /// (`bridge_post_stdin_fast`: connect 2 s, max 3 s, no retries —
    /// the next cadence/line supersedes a lost report).
    pub async fn post_active_window(&self, body: &str) -> Result<(), ExchangeError> {
        let response = self
            .request_timed(
                "POST",
                "/active-window",
                body.as_bytes(),
                &[],
                FAST_CONNECT_TIMEOUT,
                FAST_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()
    }

    /// Drains the queued guest-typing texts (`GET /input/drain`): one
    /// base64 line per queued text, empty body when the queue is
    /// empty (the shell `bridge_download_fast` fetch: connect 2 s,
    /// max 3 s).
    pub async fn drain_input(&self) -> Result<Vec<u8>, ExchangeError> {
        let response = self
            .request_timed(
                "GET",
                "/input/drain",
                b"",
                &[],
                FAST_CONNECT_TIMEOUT,
                FAST_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()?;
        Ok(response.body)
    }

    /// Signals a staged paste (`POST /input/paste` with the paste
    /// sequence as the body) and holds until the host confirms it or
    /// the wait expires. Mirrors the shell `bridge_post_paste_signal`
    /// retrying poster: connect 3 s, max 10 s per attempt, 3 attempts
    /// with a 1 s pause — but only transport failures and the
    /// bridge's 504 (paste never confirmed) are retried, where the
    /// shell's curl `--retry 2` retries exactly the transient set.
    /// Other HTTP statuses (400 bad seq, 409 another paste pending)
    /// return at once. The caller classifies `504`/`Timeout` as the
    /// signal-timeout tag, like the shell's status-file check.
    pub async fn post_paste_signal(&self, seq: u64) -> Result<(), ExchangeError> {
        let seq_text = seq.to_string();
        self.request_retrying(
            "POST",
            "/input/paste",
            seq_text.as_bytes(),
            &[],
            RetryClass::TransientAnd504,
        )
        .await?;
        Ok(())
    }

    /// The last acked payload id (`GET /clipboard/ack`).
    pub async fn get_ack(&self) -> Result<u64, ExchangeError> {
        let response = self.request("GET", "/clipboard/ack", b"", &[]).await?;
        response.ensure_success()?;
        String::from_utf8_lossy(&response.body)
            .trim()
            .parse::<u64>()
            .map_err(|_| ExchangeError::BadResponse(String::from("bad ack body")))
    }

    /// Downloads one file's bytes and verifies them against the
    /// meta-advertised `expected` size before returning anything.
    pub async fn download_clipboard_file(
        &self,
        id: u64,
        name: &str,
        expected: u64,
    ) -> Result<Vec<u8>, ExchangeError> {
        let path = format!("/clipboard/bytes/{id}/{}", percent_encode_segment(name));
        let response = self.request("GET", &path, b"", &[]).await?;
        response.ensure_success()?;
        verify_size(name, expected, response.body.len())?;
        Ok(response.body)
    }

    /// Downloads the current PNG image, verifying the signature and
    /// (when `expected` is given) the meta-advertised size.
    pub async fn download_image(&self, expected: Option<u64>) -> Result<Vec<u8>, ExchangeError> {
        let response = self.request("GET", "/clipboard/image", b"", &[]).await?;
        response.ensure_success()?;
        if !has_png_signature(&response.body) {
            return Err(ExchangeError::BadResponse(String::from(
                "image payload without PNG signature",
            )));
        }
        if let Some(expected) = expected {
            verify_size("image", expected, response.body.len())?;
        }
        Ok(response.body)
    }

    /// Posts clipboard text guest-to-host (`POST /clipboard.json`).
    pub async fn post_text(&self, text: &str) -> Result<(), ExchangeError> {
        let body = serde_json::to_vec(&serde_json::json!({"kind": "text", "text": text}))
            .map_err(|error| ExchangeError::BadResponse(error.to_string()))?;
        let response = self.request("POST", "/clipboard.json", &body, &[]).await?;
        response.ensure_success()
    }

    /// Posts a PNG image guest-to-host (`POST /clipboard/image`).
    pub async fn post_image(&self, png: &[u8]) -> Result<(), ExchangeError> {
        let response = self.request("POST", "/clipboard/image", png, &[]).await?;
        response.ensure_success()
    }

    /// Uploads one file's bytes to the share portal
    /// (`POST /files/<percent-encoded name>`).
    pub async fn upload_portal_file(&self, name: &str, bytes: &[u8]) -> Result<(), ExchangeError> {
        self.upload_portal_file_with_upload_id(name, bytes, None)
            .await
    }

    /// Uploads one file's bytes to the share portal under an explicit
    /// upload-batch id ([`PORTAL_UPLOAD_ID_HEADER`]): the bridge stages
    /// the bytes isolated under that id instead of the flat share root,
    /// so a later batch carrying the same original name cannot
    /// overwrite this batch's portal copy before it registers (and the
    /// share root — the host-served files and the guest's mounted
    /// folder — never carries clipboard uploads at all). The name in
    /// the path is still the original basename, percent-encoded.
    pub async fn upload_portal_file_with_upload_id(
        &self,
        name: &str,
        bytes: &[u8],
        upload_id: Option<u64>,
    ) -> Result<(), ExchangeError> {
        let path = format!("/files/{}", percent_encode_segment(name));
        let id_text = upload_id.map(|id| id.to_string());
        let headers: &[(&str, &str)] = match &id_text {
            Some(id) => &[(PORTAL_UPLOAD_ID_HEADER, id.as_str())],
            None => &[],
        };
        let response = self.request("POST", &path, bytes, headers).await?;
        response.ensure_success()
    }

    /// Registers portal files as the clipboard files payload
    /// (`POST /clipboard/from-files`) and returns the
    /// server-assigned payload id from the response body. The
    /// requested id line is sent for wire compatibility with older
    /// bridges/agents and ignored by the server, exactly as the
    /// shell agent sends it.
    pub async fn register_from_files(&self, names: &[String]) -> Result<u64, ExchangeError> {
        if names.is_empty() {
            return Err(ExchangeError::BadResponse(String::from(
                "no files to register",
            )));
        }
        let body = from_files_body(1, names);
        let response = self
            .request("POST", "/clipboard/from-files", body.as_bytes(), &[])
            .await?;
        response.ensure_success()?;
        String::from_utf8_lossy(&response.body)
            .trim()
            .parse::<u64>()
            .map_err(|_| ExchangeError::BadResponse(String::from("bad from-files id")))
    }

    /// Registers portal files under an explicit requested id (the
    /// shell agent's `bridge_post_stdin_body`: connect 3 s, max 10 s
    /// per attempt, 3 attempts with a 1 s pause), returning the
    /// bridge-assigned id parsed from the response body the shell
    /// way: keep only ASCII digits, take the first twenty, and fall
    /// back to `requested_id` (our own counter) when nothing parses —
    /// an older bridge answers 204 with an empty body.
    pub async fn register_from_files_with_requested_id(
        &self,
        names: &[String],
        requested_id: u64,
    ) -> Result<u64, ExchangeError> {
        if names.is_empty() {
            return Err(ExchangeError::BadResponse(String::from(
                "no files to register",
            )));
        }
        let body = from_files_body(requested_id, names);
        let response = self
            .request_retrying(
                "POST",
                "/clipboard/from-files",
                body.as_bytes(),
                &[],
                RetryClass::All,
            )
            .await?;
        let digits: Vec<u8> = response
            .body
            .iter()
            .copied()
            .filter(|byte| byte.is_ascii_digit())
            .take(20)
            .collect();
        let text = String::from_utf8_lossy(&digits).into_owned();
        Ok(text.parse::<u64>().unwrap_or(requested_id))
    }

    /// Opens one bridge connection under the shell background
    /// helpers' connect timeout (`--connect-timeout 3`).
    async fn connect_stream(authority: &str) -> Result<TcpStream, ExchangeError> {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(authority)).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(ExchangeError::Timeout),
        }
    }

    /// Reads one upload response to EOF, polling the progress/cancel
    /// callback every [`TRANSFER_POLL`] while the bridge is silent —
    /// the tail of the shell `transfer_wait_bg` loop. `sent` is the
    /// body byte count already written; a cancel here still reports
    /// [`TransferOutcome::Cancelled`], exactly like killing the curl.
    /// Generic over the transport so the cap and cancel behaviour are
    /// testable without a loopback socket.
    async fn read_upload_response<R: AsyncRead + Unpin, F: FnMut(u64) -> bool>(
        stream: &mut R,
        started: Instant,
        max_time: Duration,
        sent: u64,
        on_progress: &mut F,
    ) -> Result<TransferOutcome, ExchangeError> {
        let mut raw: Vec<u8> = Vec::new();
        let mut buffer = [0_u8; 8192];
        loop {
            if started.elapsed() > max_time {
                return Err(ExchangeError::Timeout);
            }
            match timeout(TRANSFER_POLL, stream.read(&mut buffer)).await {
                Err(_) => {
                    if on_progress(sent) {
                        return Ok(TransferOutcome::Cancelled { bytes: sent });
                    }
                }
                Ok(result) => {
                    let count = result?;
                    if count == 0 {
                        break;
                    }
                    push_response_chunk(&mut raw, &buffer[..count])?;
                }
            }
        }
        let response = parse_response(raw)?;
        response.ensure_success()?;
        Ok(TransferOutcome::Completed { bytes: sent })
    }

    /// Streams one download (`GET path`) into `dest` — the typed
    /// apply's `bridge_download_bg` + `transfer_wait_bg` pair:
    /// connect 3 s, total 120 s, and `on_progress(bytes)` invoked
    /// with the bytes written so far on the ~250 ms poll cadence
    /// (and whenever the peer stalls); returning `true` from it
    /// aborts the transfer as
    /// [`TransferOutcome::Cancelled`]. The destination is created or
    /// truncated and flushed on completion, but never renamed: the
    /// caller moves the `.part` into place only after verifying the
    /// byte count, exactly like the shell loop.
    pub async fn download_to_file(
        &self,
        path: &str,
        dest: &Path,
        mut on_progress: impl FnMut(u64) -> bool,
    ) -> Result<TransferOutcome, ExchangeError> {
        let started = Instant::now();
        let mut stream = Self::connect_stream(&self.authority).await?;
        let request = self.request_head("GET", path, 0, &[]);
        stream.write_all(request.as_bytes()).await?;
        if on_progress(0) {
            return Ok(TransferOutcome::Cancelled { bytes: 0 });
        }
        // Header block first (the bridge always closes after the
        // body, and may coalesce the first body bytes into the same
        // read, which `parse_response` keeps as the response body).
        let mut raw: Vec<u8> = Vec::new();
        let mut buffer = [0_u8; DOWNLOAD_CHUNK];
        loop {
            if started.elapsed() > DOWNLOAD_MAX_TIME {
                return Err(ExchangeError::Timeout);
            }
            match timeout(TRANSFER_POLL, stream.read(&mut buffer)).await {
                Err(_) => {
                    if on_progress(0) {
                        return Ok(TransferOutcome::Cancelled { bytes: 0 });
                    }
                }
                Ok(result) => {
                    let count = result?;
                    if count == 0 {
                        return Err(ExchangeError::BadResponse(String::from(
                            "response without headers",
                        )));
                    }
                    raw.extend_from_slice(&buffer[..count]);
                    if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                    if raw.len() > MAX_RESPONSE_HEADER_BYTES {
                        return Err(ExchangeError::BadResponse(String::from(
                            "response headers too large",
                        )));
                    }
                }
            }
        }
        let response = parse_response(raw)?;
        response.ensure_success()?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::File::create(dest).await?;
        let mut bytes = u64::try_from(response.body.len()).unwrap_or(u64::MAX);
        if !response.body.is_empty() {
            file.write_all(&response.body).await?;
            if on_progress(bytes) {
                return Ok(TransferOutcome::Cancelled { bytes });
            }
        }
        let mut last_publish = Instant::now();
        loop {
            if started.elapsed() > DOWNLOAD_MAX_TIME {
                return Err(ExchangeError::Timeout);
            }
            match timeout(TRANSFER_POLL, stream.read(&mut buffer)).await {
                Err(_) => {
                    if on_progress(bytes) {
                        return Ok(TransferOutcome::Cancelled { bytes });
                    }
                }
                Ok(result) => {
                    let count = result?;
                    if count == 0 {
                        break;
                    }
                    file.write_all(&buffer[..count]).await?;
                    bytes = bytes.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
                    if last_publish.elapsed() >= TRANSFER_POLL {
                        last_publish = Instant::now();
                        if on_progress(bytes) {
                            return Ok(TransferOutcome::Cancelled { bytes });
                        }
                    }
                }
            }
        }
        file.flush().await?;
        Ok(TransferOutcome::Completed { bytes })
    }

    /// Streams one local file as a POST body (`bridge_post_file_bg`:
    /// connect 3 s, `max_time` total — callers scale it from the
    /// file size). `on_progress(sent)` runs on the ~250 ms cadence
    /// between chunks; `true` aborts as
    /// [`TransferOutcome::Cancelled`]. A blocked write is bounded by
    /// the overall deadline rather than the poll cadence (a partial
    /// `write_all` cannot be retried without duplicating bytes).
    pub async fn post_file_streaming(
        &self,
        path: &str,
        src: &Path,
        max_time: Duration,
        on_progress: impl FnMut(u64) -> bool,
    ) -> Result<TransferOutcome, ExchangeError> {
        self.post_file_streaming_with_headers(path, src, max_time, &[], on_progress)
            .await
    }

    /// [`Self::post_file_streaming`] with extra request headers (the
    /// clipboard upload stamps its batch id via
    /// [`PORTAL_UPLOAD_ID_HEADER`] so the bridge stages the bytes
    /// isolated per batch — see [`Self::upload_portal_file_with_upload_id`]).
    pub async fn post_file_streaming_with_headers(
        &self,
        path: &str,
        src: &Path,
        max_time: Duration,
        extra_headers: &[(&str, &str)],
        on_progress: impl FnMut(u64) -> bool,
    ) -> Result<TransferOutcome, ExchangeError> {
        self.send_file_streaming("POST", path, src, max_time, extra_headers, on_progress)
            .await
    }

    /// Streams one local file as a PUT body to a DAV path (the shell
    /// `bridge_upload_file`: connect 3 s, 120 s total, no retries —
    /// the share sync's stable-only retry loop owns re-attempts).
    /// A non-success answer or a mid-stream failure is an error; the
    /// caller never trusts a partially uploaded file's state line.
    pub async fn put_file_streaming(
        &self,
        path: &str,
        src: &Path,
        max_time: Duration,
    ) -> Result<(), ExchangeError> {
        self.send_file_streaming("PUT", path, src, max_time, &[], |_| false)
            .await?;
        Ok(())
    }

    /// Shared streaming file sender behind [`Self::post_file_streaming`]
    /// and [`Self::put_file_streaming`].
    async fn send_file_streaming(
        &self,
        method: &str,
        path: &str,
        src: &Path,
        max_time: Duration,
        extra_headers: &[(&str, &str)],
        mut on_progress: impl FnMut(u64) -> bool,
    ) -> Result<TransferOutcome, ExchangeError> {
        let started = Instant::now();
        let total = tokio::fs::metadata(src).await?.len();
        let mut stream = Self::connect_stream(&self.authority).await?;
        let request = self.request_head(method, path, total, extra_headers);
        stream.write_all(request.as_bytes()).await?;
        if on_progress(0) {
            return Ok(TransferOutcome::Cancelled { bytes: 0 });
        }
        let mut file = tokio::fs::File::open(src).await?;
        let mut sent: u64 = 0;
        let mut buffer = vec![0_u8; UPLOAD_CHUNK];
        let mut last_publish = Instant::now();
        loop {
            if started.elapsed() > max_time {
                return Err(ExchangeError::Timeout);
            }
            let count = file.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            stream.write_all(&buffer[..count]).await?;
            sent = sent.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
            if last_publish.elapsed() >= TRANSFER_POLL {
                last_publish = Instant::now();
                if on_progress(sent) {
                    return Ok(TransferOutcome::Cancelled { bytes: sent });
                }
            }
        }
        stream.flush().await?;
        Self::read_upload_response(&mut stream, started, max_time, sent, &mut on_progress).await
    }

    /// Streams an in-memory body as a POST (`bridge_post_file_bg`
    /// over the guest image temp file): same contract as
    /// [`Self::post_file_streaming`].
    pub async fn post_bytes_streaming(
        &self,
        path: &str,
        body: &[u8],
        max_time: Duration,
        mut on_progress: impl FnMut(u64) -> bool,
    ) -> Result<TransferOutcome, ExchangeError> {
        let started = Instant::now();
        let mut stream = Self::connect_stream(&self.authority).await?;
        let body_len = u64::try_from(body.len()).unwrap_or(u64::MAX);
        let request = self.request_head("POST", path, body_len, &[]);
        stream.write_all(request.as_bytes()).await?;
        if on_progress(0) {
            return Ok(TransferOutcome::Cancelled { bytes: 0 });
        }
        let mut sent: u64 = 0;
        let mut last_publish = Instant::now();
        for chunk in body.chunks(UPLOAD_CHUNK) {
            if started.elapsed() > max_time {
                return Err(ExchangeError::Timeout);
            }
            stream.write_all(chunk).await?;
            sent = sent.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
            if last_publish.elapsed() >= TRANSFER_POLL {
                last_publish = Instant::now();
                if on_progress(sent) {
                    return Ok(TransferOutcome::Cancelled { bytes: sent });
                }
            }
        }
        stream.flush().await?;
        Self::read_upload_response(&mut stream, started, max_time, sent, &mut on_progress).await
    }

    /// GETs `path` with the shell `bridge_download` classification
    /// (connect 3 s, max 10 s per attempt, 3 attempts with a 1 s
    /// pause): only the `.reims-folders` fetch and the dav-manifest
    /// fetch use it — bulk/background work whose callers already run
    /// off the 1s loop.
    pub async fn fetch_bytes_retrying(&self, path: &str) -> Result<Vec<u8>, ExchangeError> {
        let response = self
            .request_retrying("GET", path, b"", &[], RetryClass::All)
            .await?;
        Ok(response.body)
    }

    /// Fetches one root's manifest (`GET /dav-manifest/<id>`, the
    /// retrying bulk download above): one tab-separated line per
    /// regular file — base64 relative path, size, mtime epoch.
    pub async fn fetch_dav_manifest(&self, root_id: &str) -> Result<Vec<u8>, ExchangeError> {
        let path = format!("/dav-manifest/{}", percent_encode_segment(root_id));
        self.fetch_bytes_retrying(&path).await
    }

    /// Fetches the named-folder list (`GET /dav/.reims-folders`, one
    /// folder id per line), never read through the canonical share
    /// link (it may point at a wedged mount).
    pub async fn fetch_folders_list(&self) -> Result<Vec<u8>, ExchangeError> {
        self.fetch_bytes_retrying("/dav/.reims-folders").await
    }

    /// Downloads one DAV body to a temp file (`bridge_download_long`:
    /// connect 3 s, 120 s total, no retries) via the streaming
    /// downloader; the caller moves the temp into place only after
    /// its edit-during-transfer checks pass.
    pub async fn download_dav_to_file(&self, path: &str, dest: &Path) -> Result<(), ExchangeError> {
        self.download_to_file(path, dest, |_| false).await?;
        Ok(())
    }

    /// Deletes one DAV path (`bridge_delete`: connect 3 s, max 10 s,
    /// no retries).
    pub async fn dav_delete(&self, path: &str) -> Result<(), ExchangeError> {
        let response = self
            .request_timed(
                "DELETE",
                path,
                b"",
                &[],
                CONNECT_TIMEOUT,
                RETRY_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()
    }

    /// Reads one DAV path's `getlastmodified` epoch seconds via a
    /// Depth: 0 PROPFIND (`bridge_propfind` + `remote_mtime_of`:
    /// connect 3 s, max 10 s). `Ok(None)` when the bridge answers
    /// without the property or the date does not parse — the share
    /// sync preserves the previous state line in that case rather
    /// than inventing remote fields (the shell's sharp edge).
    pub async fn dav_remote_mtime(&self, path: &str) -> Result<Option<u64>, ExchangeError> {
        let response = self
            .request_timed(
                "PROPFIND",
                path,
                b"",
                &[("Depth", "0")],
                CONNECT_TIMEOUT,
                RETRY_TOTAL_TIMEOUT,
            )
            .await?;
        response.ensure_success()?;
        let xml = String::from_utf8_lossy(&response.body);
        let date = xml
            .split("<D:getlastmodified>")
            .nth(1)
            .and_then(|rest| rest.split('<').next());
        Ok(date.and_then(parse_http_date_epoch))
    }
}

/// True when `name` is a single safe path segment (the guest-side
/// mirror of the bridge's basename validation for names it is about
/// to join onto a download directory). Delegates to the clipboard
/// name predicate (`guest_clip_name_ok`, aligned with core's
/// `is_valid_clipboard_name`): at most 255 bytes, not `.`/`..`, no
/// edge space or trailing dot, and no control or reserved
/// (`/ \ : * ? " < > |`) characters — a tighter gate than the
/// separator-only check this replaces, so a hostile or garbled meta
/// name refuses the payload before any path is joined.
pub(crate) fn is_safe_download_name(name: &str) -> bool {
    guest_clip_name_ok(name)
}

/// One longpoll tick of the exchange: poll, and when the host posted
/// a new payload, download and size-verify it, write it to the
/// pasteboard, then ack and record its id. A download whose bytes
/// contradict the meta is refused before any pasteboard write and
/// never acked. `None` means "nothing new" (304, or the defensive
/// echo guard when the meta id already equals `host_last_id`).
pub async fn poll_and_apply(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    state: &mut GuestExchangeState,
    download_dir: &Path,
    wait_secs: u64,
) -> Result<Option<ApplyOutcome>, ExchangeError> {
    let response = client.longpoll_meta(state.host_last_id, wait_secs).await?;
    if response.unchanged {
        return Ok(None);
    }
    let meta = response
        .meta
        .ok_or_else(|| ExchangeError::BadResponse(String::from("changed without meta")))?;
    if meta.id == state.host_last_id && state.host_last_id != 0 {
        // Echo guard: this payload is already recorded as ours or
        // already applied — never write it to the pasteboard again.
        return Ok(None);
    }
    match meta.kind.as_str() {
        "text" => {
            // The line-form meta carries no text; fetch the typed
            // JSON form for the payload itself.
            let text = fetch_meta_text(client, meta.id).await?;
            pasteboard.write_text(&text, false)?;
        }
        "files" => {
            let expected: Vec<(String, u64)> = meta
                .files
                .iter()
                .map(|file| (file.name.clone(), file.size))
                .collect();
            apply_files_with_expected(client, pasteboard, download_dir, meta.id, &expected).await?;
        }
        "image" => {
            let png = client.download_image(meta.size).await?;
            pasteboard.write_image_png(&png)?;
        }
        other => {
            return Err(ExchangeError::BadResponse(format!(
                "unknown clipboard kind {other}"
            )));
        }
    }
    client.ack(meta.id).await?;
    state.host_last_id = meta.id;
    Ok(Some(ApplyOutcome::Applied { id: meta.id }))
}

/// Fetches the text of the current payload through the JSON meta
/// endpoint, re-checking that it is still the payload `id` (a host
/// post racing the poll must not apply the wrong text under `id`).
async fn fetch_meta_text(client: &BridgeClient, id: u64) -> Result<String, ExchangeError> {
    let response = client.request("GET", "/clipboard.json", b"", &[]).await?;
    response.ensure_success()?;
    let meta: ClipboardMetaWire = serde_json::from_slice(&response.body)
        .map_err(|error| ExchangeError::BadResponse(error.to_string()))?;
    if meta.id != id || meta.kind != "text" {
        return Err(ExchangeError::BadResponse(format!(
            "payload changed during apply: meta id {id}, fetched {} id {}",
            meta.kind, meta.id
        )));
    }
    meta.text
        .ok_or_else(|| ExchangeError::BadResponse(String::from("text meta without text")))
}

/// Downloads one files payload by explicit expectation, writes the
/// files under `download_dir/clip-<id>/`, then publishes their paths
/// to the pasteboard. Every size is verified before the pasteboard
/// write; any mismatch (or unsafe name, or download failure) leaves
/// the pasteboard untouched.
pub async fn apply_files_with_expected(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    download_dir: &Path,
    id: u64,
    expected: &[(String, u64)],
) -> Result<(), ExchangeError> {
    if expected.is_empty() {
        return Err(ExchangeError::BadResponse(String::from(
            "files meta without files",
        )));
    }
    let mut downloads: Vec<(String, Vec<u8>)> = Vec::with_capacity(expected.len());
    for (name, size) in expected {
        if !is_safe_download_name(name) {
            return Err(ExchangeError::BadResponse(format!(
                "unsafe clipboard file name {name:?}"
            )));
        }
        let bytes = client.download_clipboard_file(id, name, *size).await?;
        downloads.push((name.clone(), bytes));
    }
    let dir = download_dir.join(format!("clip-{id}"));
    tokio::fs::create_dir_all(&dir).await?;
    let mut paths: Vec<PathBuf> = Vec::with_capacity(downloads.len());
    for (name, bytes) in &downloads {
        let path = dir.join(name);
        // Defense in depth behind `is_safe_download_name`: the joined
        // path must stay inside the per-payload directory (a Windows
        // drive-relative name would replace it).
        if !path.starts_with(&dir) {
            return Err(ExchangeError::BadResponse(format!(
                "clipboard file name {name:?} escapes the download directory"
            )));
        }
        tokio::fs::write(&path, bytes).await?;
        paths.push(path);
    }
    pasteboard.write_files(&paths)?;
    Ok(())
}

/// Uploads the pasteboard text guest-to-host and records the
/// server-assigned payload id in `state.host_last_id`, so the next
/// poll reads the echo as already-seen (echo suppression).
pub async fn upload_guest_text(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    state: &mut GuestExchangeState,
) -> Result<u64, ExchangeError> {
    let text = pasteboard
        .text()?
        .ok_or_else(|| ExchangeError::BadResponse(String::from("no text on the pasteboard")))?;
    client.post_text(&text).await?;
    let id = client.fetch_meta().await?.id;
    state.host_last_id = id;
    Ok(id)
}

/// Uploads the pasteboard PNG guest-to-host and records the
/// server-assigned payload id (echo suppression, as
/// [`upload_guest_text`]).
pub async fn upload_guest_image(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    state: &mut GuestExchangeState,
) -> Result<u64, ExchangeError> {
    let png = pasteboard.image_png()?.ok_or_else(|| {
        ExchangeError::BadResponse(String::from("no PNG image on the pasteboard"))
    })?;
    client.post_image(&png).await?;
    let id = client.fetch_meta().await?.id;
    state.host_last_id = id;
    Ok(id)
}

/// Uploads local files guest-to-host: each file's bytes go to the
/// `/files` portal under its original basename (same-basename files
/// in one batch take the macOS ` copy` names, never a stamped prefix),
/// staged bridge-side under one upload-batch id, then one
/// `/clipboard/from-files` registration — carrying the same batch id
/// — publishes them as a files payload under a server-assigned id,
/// which is recorded for echo suppression.
pub async fn upload_guest_files(
    client: &BridgeClient,
    paths: &[PathBuf],
    state: &mut GuestExchangeState,
) -> Result<u64, ExchangeError> {
    if paths.is_empty() {
        return Err(ExchangeError::BadResponse(String::from(
            "no files to upload",
        )));
    }
    // The batch id only keys the bridge-side staging directory (and
    // rides the registration's `id=` line, which the bridge otherwise
    // ignores for payload-id assignment): derive it from the last
    // server id this guest saw so consecutive batches never share a
    // staging dir.
    let upload_id = state.host_last_id.saturating_add(1).max(1);
    let mut names: Vec<String> = Vec::with_capacity(paths.len());
    for path in paths {
        let base = path
            .file_name()
            .ok_or_else(|| ExchangeError::BadResponse(format!("no file name in {path:?}")))?
            .to_string_lossy()
            .into_owned();
        let name = unique_macos_name(&base, &mut names);
        let bytes = tokio::fs::read(path).await?;
        client
            .upload_portal_file_with_upload_id(&name, &bytes, Some(upload_id))
            .await?;
    }
    let id = client
        .register_from_files_with_requested_id(&names, upload_id)
        .await?;
    state.host_last_id = id;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encode_matches_the_bridge_segment_encoder() {
        assert_eq!(
            percent_encode_segment("clip-2-guest spaced.txt"),
            "clip-2-guest%20spaced.txt"
        );
        assert_eq!(percent_encode_segment("a+b/c"), "a%2Bb%2Fc");
        assert_eq!(percent_encode_segment("plain-._~"), "plain-._~");
        // UTF-8 bytes are encoded byte-wise (отчёт starts D0 BE ...).
        assert_eq!(
            percent_encode_segment("отчёт.txt"),
            "%D0%BE%D1%82%D1%87%D1%91%D1%82.txt"
        );
    }

    #[test]
    fn percent_encode_path_keeps_separators_and_encodes_the_rest() {
        assert_eq!(
            percent_encode_path("sub dir/отчёт (1).pdf"),
            "sub%20dir/%D0%BE%D1%82%D1%87%D1%91%D1%82%20%281%29.pdf"
        );
        assert_eq!(percent_encode_path("a/b-._~c.txt"), "a/b-._~c.txt");
        assert_eq!(percent_encode_path("a+b"), "a%2Bb");
    }

    #[test]
    fn http_date_parses_the_bridge_spelling_and_rejects_garbage() {
        // 2015-10-21 07:28:00 GMT is epoch 1445412480 (the RFC 7231
        // example instant).
        assert_eq!(
            parse_http_date_epoch("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(1_445_412_480)
        );
        assert_eq!(
            parse_http_date_epoch("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(0)
        );
        assert_eq!(
            parse_http_date_epoch("Sat, 29 Feb 2020 12:00:00 GMT"),
            Some(1_582_977_600)
        );
        assert_eq!(parse_http_date_epoch("garbage"), None);
        assert_eq!(parse_http_date_epoch("Wed, 21 Foo 2015 07:28:00 GMT"), None);
        assert_eq!(parse_http_date_epoch("Wed, 21 Oct 2015 25:28:00 GMT"), None);
        assert_eq!(parse_http_date_epoch(""), None);
    }

    #[test]
    fn meta_body_parses_all_three_kinds() {
        let text_meta = parse_meta_body(b"kind=text\nid=7\n").expect("text meta");
        assert_eq!(text_meta.kind, "text");
        assert_eq!(text_meta.id, 7);
        assert!(text_meta.files.is_empty());
        // A meta written before the method line existed parses with
        // no method (the journal then renders without a chip).
        assert_eq!(text_meta.method, None);

        let files_meta = parse_meta_body(
            b"kind=files\nid=3\nmethod=drag\nname=a.txt\nsize=3\nname=b.bin\nsize=4\n",
        )
        .expect("files meta");
        assert_eq!(files_meta.method.as_deref(), Some("drag"));
        assert_eq!(
            files_meta.files,
            vec![
                FileMetaWire {
                    name: String::from("a.txt"),
                    size: 3
                },
                FileMetaWire {
                    name: String::from("b.bin"),
                    size: 4
                },
            ]
        );

        let image_meta = parse_meta_body(b"kind=image\nid=9\nsize=68\n").expect("image meta");
        assert_eq!(image_meta.size, Some(68));

        assert!(parse_meta_body(b"kind=text\nid=nope\n").is_err());
        assert!(parse_meta_body(b"id=1\n").is_err());
        assert!(parse_meta_body(b"kind=files\nid=1\nname=a.txt\n").is_err());
        assert!(parse_meta_body(b"garbage\n").is_err());
    }

    #[test]
    fn policy_header_parses_the_bridge_spelling() {
        let parsed = PolicyHeader::parse("enabled=1;dir=bidirectional;text=1;files=1;images=1")
            .expect("policy");
        assert!(parsed.enabled);
        assert_eq!(parsed.direction, "bidirectional");
        assert!(parsed.text && parsed.files && parsed.images);

        let off = PolicyHeader::parse("enabled=0;dir=host_to_guest;text=1;files=0;images=0")
            .expect("policy");
        assert!(!off.enabled);
        assert_eq!(off.direction, "host_to_guest");
        assert!(off.text && !off.files && !off.images);

        assert_eq!(PolicyHeader::parse("dir=bidirectional"), None);
        assert_eq!(PolicyHeader::parse("enabled=1"), None);
    }

    #[test]
    fn verify_size_accepts_matches_and_names_mismatches() {
        verify_size("a.txt", 3, 3).expect("matching size");
        let error = verify_size("a.txt", 4, 3).expect_err("mismatch");
        assert!(matches!(
            error,
            ExchangeError::SizeMismatch {
                name: ref by_name,
                expected: 4,
                actual: 3,
            } if by_name == "a.txt"
        ));
        assert_eq!(error.status(), None);
    }

    #[test]
    fn response_parsing_splits_status_headers_body() {
        let raw = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 3\r\nRetry-After: 5\r\nConnection: close\r\n\r\nno! ".to_vec();
        let response = parse_response(raw).expect("response");
        assert_eq!(response.status, 503);
        assert_eq!(response.header("retry-after"), Some("5"));
        assert_eq!(response.body, b"no! ");
        assert!(parse_response(b"nonsense".to_vec()).is_err());
    }

    #[test]
    fn response_buffer_never_exceeds_the_cap() {
        let mut raw = Vec::new();
        let mut accepted = 0;
        for chunk_len in [
            1usize, 7, 4096, 8192, 8192, 8192, 8192, 8192, 8192, 8192, 8192, 8192,
        ] {
            let chunk = vec![b'x'; chunk_len];
            if push_response_chunk(&mut raw, &chunk).is_err() {
                break;
            }
            accepted += 1;
            assert!(raw.len() <= MAX_RESPONSE_HEADER_BYTES);
            assert!(
                raw.capacity() <= MAX_RESPONSE_HEADER_BYTES,
                "capacity {} after {} bytes",
                raw.capacity(),
                raw.len()
            );
        }
        assert!(accepted >= 8, "everything below the cap is accepted");
        let mut exact = vec![b'x'; MAX_RESPONSE_HEADER_BYTES];
        assert!(
            push_response_chunk(&mut exact, b"y").is_err(),
            "one byte over the cap is refused"
        );
        assert_eq!(exact.len(), MAX_RESPONSE_HEADER_BYTES);
    }

    /// A/B measurement, run with `--nocapture`: the old header-slice
    /// body copy versus the owned in-place parse of a synthetic 32 MiB
    /// response. The pointer assertion is the proof: the parsed body
    /// still starts at the input allocation, so nothing was copied.
    #[test]
    fn response_parse_keeps_the_body_in_the_input_allocation() {
        const BODY: usize = 32 * 1024 * 1024;
        let head =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {BODY}\r\nConnection: close\r\n\r\n");
        let mut raw = head.as_bytes().to_vec();
        raw.resize(head.len() + BODY, b'x');
        let input_ptr = raw.as_ptr();

        // Before: the body is copied out of a borrowed response.
        let started = Instant::now();
        let header_end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("synthetic headers");
        let copied = raw[header_end + 4..].to_vec();
        let copy_elapsed = started.elapsed();
        drop(copied);

        // After: the body is carved out of the owned buffer in place.
        let started = Instant::now();
        let response = parse_response(raw).expect("synthetic response");
        let parse_elapsed = started.elapsed();
        println!(
            "32 MiB response: copy elapsed={copy_elapsed:?}; \
             in-place elapsed={parse_elapsed:?}"
        );
        assert_eq!(response.body.len(), BODY);
        assert_eq!(
            response.body.as_ptr(),
            input_ptr,
            "the parsed body must stay in the input allocation (no copy)"
        );
    }

    /// A scripted in-memory transport for the upload-response reader:
    /// the real socket's read shape (at most 8 KiB per call, EOF at the
    /// end of the script) without a loopback port.
    struct ScriptedReader {
        script: Vec<u8>,
        pos: usize,
    }

    impl ScriptedReader {
        fn new(script: Vec<u8>) -> Self {
            Self { script, pos: 0 }
        }
    }

    impl tokio::io::AsyncRead for ScriptedReader {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let this = self.get_mut();
            let remaining = this.script.len() - this.pos;
            let count = remaining.min(buf.remaining()).min(8192);
            let start = this.pos;
            buf.put_slice(&this.script[start..start + count]);
            this.pos += count;
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// A well-formed bridge answer carrying `body_len` filler body
    /// bytes (the shape a misbehaving peer could send an upload).
    fn synthetic_response(body_len: usize) -> Vec<u8> {
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n")
                .into_bytes();
        response.resize(response.len() + body_len, b'x');
        response
    }

    #[tokio::test]
    async fn oversized_upload_response_is_refused_at_the_cap() {
        let response = synthetic_response(MAX_RESPONSE_HEADER_BYTES * 4);
        let response_len = response.len();
        let mut transport = ScriptedReader::new(response);
        let error = BridgeClient::read_upload_response(
            &mut transport,
            Instant::now(),
            Duration::from_secs(5),
            0,
            &mut |_| false,
        )
        .await
        .expect_err("an oversized upload response must be refused");
        assert!(matches!(error, ExchangeError::BadResponse(_)), "{error:?}");
        assert!(error.to_string().contains("exceeds"), "{error}");
        // The buffer never grew past the cap: reading stopped at the
        // first chunk that would have crossed it (the transport is not
        // drained into the guest's memory).
        assert!(
            transport.pos <= MAX_RESPONSE_HEADER_BYTES + 8192,
            "read {} of {response_len} bytes",
            transport.pos
        );
    }

    #[test]
    fn download_names_must_be_single_segments() {
        assert!(is_safe_download_name("a.txt"));
        assert!(is_safe_download_name("отчёт (1).pdf"));
        assert!(is_safe_download_name(".hidden"), "a leading dot passes");
        assert!(!is_safe_download_name("a/b.txt"));
        assert!(!is_safe_download_name("a\\b.txt"));
        assert!(!is_safe_download_name(".."));
        assert!(!is_safe_download_name(""));
        // The tightened clipboard predicate: reserved characters,
        // controls (incl. C1), edge spaces, a trailing dot and
        // overlong names all refuse now.
        for bad in [
            "a:b.txt", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "trail.", "trail ", " lead",
            "a\tb", "a\u{1f}b", "a\u{7f}b", "a\u{85}b",
        ] {
            assert!(!is_safe_download_name(bad), "reject {bad:?}");
        }
        assert!(!is_safe_download_name(&"a".repeat(256)));
        assert!(is_safe_download_name(&"a".repeat(255)));
    }

    #[test]
    fn request_head_matches_the_wire_shape() {
        let client = BridgeClient::new("127.0.0.1:9", "tok");
        assert_eq!(
            client.request_head("POST", "/x", 3, &[("A", "b"), ("C", "d")]),
            "POST /x HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer tok\r\nContent-Length: 3\r\nConnection: close\r\nA: b\r\nC: d\r\n\r\n"
        );
        assert_eq!(
            client.request_head("GET", "/y", 0, &[]),
            "GET /y HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer tok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn from_files_body_carries_the_id_and_name_lines() {
        assert_eq!(
            from_files_body(7, &[String::from("a.txt"), String::from("b c.bin")]),
            "id=7\nname=a.txt\nname=b c.bin\n"
        );
        assert_eq!(from_files_body(1, &[]), "id=1\n");
    }
}
