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
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::{Pasteboard, PasteboardError, has_png_signature};

/// Overall per-request budget (a 128 MiB download on a good link is
/// far under this; the server-side request timeout is 10 s per read
/// chunk).
const REQUEST_BUDGET: Duration = Duration::from_secs(120);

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
    /// True on a `304 Not Modified` answer.
    pub unchanged: bool,
    /// The current payload meta on a `200` answer.
    pub meta: Option<ClipboardMetaWire>,
    /// The parsed `X-Clip-Policy` header, when present.
    pub policy: Option<PolicyHeader>,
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
/// (the bridge always sends `Content-Length` and closes).
fn parse_response(raw: &[u8]) -> Result<HttpResponse, ExchangeError> {
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| ExchangeError::BadResponse(String::from("response without headers")))?;
    let header = String::from_utf8_lossy(&raw[..header_end]).into_owned();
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
    Ok(HttpResponse {
        status,
        headers,
        body: raw[header_end + 4..].to_vec(),
    })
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
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            return Err(bad("line without ="));
        };
        match key {
            "kind" => kind = Some(value.to_owned()),
            "id" => {
                id = Some(value.parse::<u64>().map_err(|_| bad("unparseable id"))?);
            }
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
    })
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
        let mut raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.token,
            body.len()
        )
        .into_bytes();
        for (name, value) in extra_headers {
            raw.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        raw.extend_from_slice(body);
        let exchange = async {
            let mut stream = TcpStream::connect(&self.authority).await?;
            stream.write_all(&raw).await?;
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await?;
            Ok::<Vec<u8>, std::io::Error>(response)
        };
        let raw_response = timeout(REQUEST_BUDGET, exchange)
            .await
            .map_err(|_| ExchangeError::Timeout)??;
        parse_response(&raw_response)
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
        let path = format!("/clipboard/meta?since={since}&wait={wait_secs}");
        let response = self.request("GET", &path, b"", &[]).await?;
        let policy = response
            .header("x-clip-policy")
            .and_then(PolicyHeader::parse);
        match response.status {
            304 => Ok(MetaResponse {
                unchanged: true,
                meta: None,
                policy,
            }),
            200 => Ok(MetaResponse {
                unchanged: false,
                meta: Some(parse_meta_body(&response.body)?),
                policy,
            }),
            _ => Err(ExchangeError::Status {
                status: response.status,
                body: String::from_utf8_lossy(&response.body).trim().to_owned(),
            }),
        }
    }

    /// The immediate meta read (`GET /clipboard/meta`, no query):
    /// the current payload's meta, whatever its id.
    pub async fn fetch_meta(&self) -> Result<ClipboardMetaWire, ExchangeError> {
        let response = self.request("GET", "/clipboard/meta", b"", &[]).await?;
        response.ensure_success()?;
        parse_meta_body(&response.body)
    }

    /// Records `id` as applied (`POST /clipboard/ack`).
    pub async fn ack(&self, id: u64) -> Result<(), ExchangeError> {
        let response = self
            .request("POST", "/clipboard/ack", id.to_string().as_bytes(), &[])
            .await?;
        response.ensure_success()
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
        let path = format!("/files/{}", percent_encode_segment(name));
        let response = self.request("POST", &path, bytes, &[]).await?;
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
        let mut body = String::from("id=1\n");
        for name in names {
            body.push_str(&format!("name={name}\n"));
        }
        let response = self
            .request("POST", "/clipboard/from-files", body.as_bytes(), &[])
            .await?;
        response.ensure_success()?;
        String::from_utf8_lossy(&response.body)
            .trim()
            .parse::<u64>()
            .map_err(|_| ExchangeError::BadResponse(String::from("bad from-files id")))
    }
}

/// True when `name` is a single safe path segment (the guest-side
/// mirror of the bridge's basename validation for names it is about
/// to join onto a download directory).
fn is_safe_download_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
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
/// `/files` portal, then one `/clipboard/from-files` registration
/// publishes them as a files payload under a server-assigned id,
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
    let mut names: Vec<String> = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path
            .file_name()
            .ok_or_else(|| ExchangeError::BadResponse(format!("no file name in {path:?}")))?
            .to_string_lossy()
            .into_owned();
        if names.contains(&name) {
            return Err(ExchangeError::BadResponse(format!(
                "duplicate file name {name:?}"
            )));
        }
        let bytes = tokio::fs::read(path).await?;
        client.upload_portal_file(&name, &bytes).await?;
        names.push(name);
    }
    let id = client.register_from_files(&names).await?;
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
    fn meta_body_parses_all_three_kinds() {
        let text_meta = parse_meta_body(b"kind=text\nid=7\n").expect("text meta");
        assert_eq!(text_meta.kind, "text");
        assert_eq!(text_meta.id, 7);
        assert!(text_meta.files.is_empty());

        let files_meta =
            parse_meta_body(b"kind=files\nid=3\nname=a.txt\nsize=3\nname=b.bin\nsize=4\n")
                .expect("files meta");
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
        let raw = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 3\r\nRetry-After: 5\r\nConnection: close\r\n\r\nno! ";
        let response = parse_response(raw).expect("response");
        assert_eq!(response.status, 503);
        assert_eq!(response.header("retry-after"), Some("5"));
        assert_eq!(response.body, b"no! ");
        assert!(parse_response(b"nonsense").is_err());
    }

    #[test]
    fn download_names_must_be_single_segments() {
        assert!(is_safe_download_name("a.txt"));
        assert!(is_safe_download_name("отчёт (1).pdf"));
        assert!(!is_safe_download_name("a/b.txt"));
        assert!(!is_safe_download_name("a\\b.txt"));
        assert!(!is_safe_download_name(".."));
        assert!(!is_safe_download_name(""));
    }
}
