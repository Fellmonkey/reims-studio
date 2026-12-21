//! Connection handling and routing: read one request per connection
//! (streaming WebDAV PUT bodies straight to disk, buffering everything
//! else under a size cap), then route it to the health/bootstrap,
//! clipboard and file-portal handlers or on to WebDAV. Accepting never
//! waits on a slot: each accepted connection runs as its own task under
//! a request deadline, and buffered body memory is bounded across
//! connections by a shared byte budget, so stalled connections cannot
//! starve `/health` or the other small routes.

mod clipboard_bytes;
mod clipboard_http;
mod dispatch;
pub(crate) mod dns;
mod manifest;

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore};
use tokio::time::timeout;

use crate::dav::{handle_dav_put, is_dav_path};
use crate::http::{find_headers, header_value, parse_request_line, respond};
use crate::{
    BridgeConfig, BridgeError, ClipboardState, MAX_HEADER_BYTES, REQUEST_TIMEOUT, State,
    buffered_body_cap,
};

/// Read size for header and body chunks: larger reads mean fewer
/// syscalls and fewer buffer growth steps for a big buffered body. The
/// header loop still enforces [`MAX_HEADER_BYTES`] on what it assembles.
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// Total declared bytes of buffered request bodies in flight at once: the
/// weighted-semaphore budget a buffered body acquires its declared
/// `Content-Length` from (once known) and releases after its handler is
/// done with it. One full default-cap body is about 178 MiB, so this
/// admits eight of them at once - the worst case the old per-connection
/// slot cap bounded - while a small request (a DNS query, `/health`'s
/// empty body) is never blocked behind a stalled large one. Sized from
/// the default cap, not the live policy: it must stay above any validated
/// policy's buffered cap (at most about 691 MiB) so one request can
/// always acquire its whole declared length instead of deadlocking.
const MAX_BUFFERED_BODY_BYTES: usize = 8 * crate::MAX_BODY_BYTES;

/// Overall deadline of one buffered request, headers included. Every
/// single read is already bounded by [`REQUEST_TIMEOUT`], but a peer
/// dripping one byte just inside that bound would otherwise hold a
/// connection forever; the deadline reaps it. WebDAV PUT bodies keep
/// their per-read bound only: they stream to disk (bounded by
/// `MAX_DAV_BYTES`, not by a buffer) and a slow-but-progressing transfer
/// must not be killed.
const REQUEST_DEADLINE: Duration = Duration::from_secs(300);

/// One read bounded by both the per-read [`REQUEST_TIMEOUT`] and the
/// request deadline, whichever expires first: a silent peer times out at
/// the per-read bound, a slow-drip peer at the deadline.
async fn read_before<R>(
    reader: &mut R,
    chunk: &mut [u8],
    deadline: Instant,
) -> Result<usize, BridgeError>
where
    R: AsyncRead + Unpin,
{
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(BridgeError::Timeout);
    }
    timeout(remaining.min(REQUEST_TIMEOUT), reader.read(chunk))
        .await
        .map_err(|_| BridgeError::Timeout)?
        .map_err(BridgeError::from)
}

/// Acquires `content_length` bytes of the shared buffered-body budget,
/// bounded by the request deadline. An empty body skips the budget
/// entirely: a zero-byte acquisition always succeeds, but bodyless
/// requests like `/health` must never touch it at all.
async fn acquire_body_budget(
    budget: &Semaphore,
    content_length: usize,
    deadline: Instant,
) -> Result<Option<tokio::sync::SemaphorePermit<'_>>, BridgeError> {
    if content_length == 0 {
        return Ok(None);
    }
    let wanted = u32::try_from(content_length).unwrap_or(u32::MAX);
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(BridgeError::Timeout);
    }
    match timeout(remaining, budget.acquire_many(wanted)).await {
        Ok(Ok(permit)) => Ok(Some(permit)),
        Ok(Err(_)) => Err(BridgeError::InvalidRequest(String::from(
            "body budget closed unexpectedly",
        ))),
        Err(_) => Err(BridgeError::Timeout),
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    state: Arc<State>,
    body_budget: Arc<Semaphore>,
) -> Result<(), BridgeError> {
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    let header_end = loop {
        let read = read_before(&mut stream, &mut chunk, deadline).await?;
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
        // Hand the already-read body prefix over without copying, and
        // drop the header buffer before the upload starts streaming.
        let initial = buffer.split_off(header_end + 4);
        drop(buffer);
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
    // caps stay authoritative for clipboard payloads - this gate only
    // bounds what gets buffered. The byte budget is a second, hard
    // ceiling: a hand-built policy larger than it would otherwise wait
    // for permits that can never exist.
    let body_cap = buffered_body_cap(&state.clipboard_policy_snapshot().limits);
    let buffer_ceiling = body_cap.min(MAX_BUFFERED_BODY_BYTES);
    if content_length > buffer_ceiling {
        respond(
            &mut stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await?;
        return Err(BridgeError::InvalidRequest(format!(
            "body of {content_length} bytes exceeds {buffer_ceiling}"
        )));
    }

    // Only the body prefix moves on: the header buffer is dropped before
    // the rest of the body is read or dispatched.
    let leftover = buffer.split_off(header_end + 4);
    drop(buffer);
    // The declared length is charged to the shared budget before anything
    // is read or allocated for it, and released after the handler is done:
    // concurrent large bodies queue for bytes instead of each stacking a
    // full buffer, and a request that declared a body but never sends it
    // holds budget, not memory.
    let body_permit = acquire_body_budget(&body_budget, content_length, deadline).await?;
    let body = read_buffered_body(&mut stream, leftover, content_length, deadline).await?;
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
    let result = dispatch::dispatch(&mut stream, &state, &method, &target, body, &header).await;
    drop(body_permit);
    result
}

/// Reads one buffered request body: `leftover` bytes already consumed past
/// the header block, then more from `reader` until exactly
/// `content_length` bytes are held or `deadline` passes.
///
/// Capacity grows with what is actually read, never with the declared
/// length: before each read at most `min(remaining, max(body.len(),
/// READ_CHUNK_BYTES))` more bytes are reserved, so a request that declares
/// a large body and sends nothing (or a few bytes) pins only a chunk's
/// worth, and a header-only request declaring 178 MiB pins nothing. Asking
/// for the current length doubles the buffer each time, keeping a long
/// body at O(log n) allocations instead of one reallocation per chunk.
/// Returns fewer than `content_length` bytes when the peer closes early
/// (the caller answers the truncated-body 400); read failures, timeouts
/// and the deadline come back as [`BridgeError`].
pub(crate) async fn read_buffered_body<R>(
    reader: &mut R,
    leftover: Vec<u8>,
    content_length: usize,
    deadline: Instant,
) -> Result<Vec<u8>, BridgeError>
where
    R: AsyncRead + Unpin,
{
    let mut body = leftover;
    body.truncate(content_length);
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    while body.len() < content_length {
        let remaining = content_length - body.len();
        body.reserve_exact(remaining.min(body.len().max(READ_CHUNK_BYTES)));
        let read = read_before(
            reader,
            &mut chunk[..remaining.min(READ_CHUNK_BYTES)],
            deadline,
        )
        .await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok(body)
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
        install_secret: config.install_secret,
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
    let body_budget = Arc::new(Semaphore::new(MAX_BUFFERED_BODY_BYTES));
    loop {
        // Never wait on a slot before accepting: a stalled connection (a
        // header drip, a long WebDAV transfer) must not stop new ones from
        // being accepted and served. Each task bounds its own request by
        // the deadline, and buffered body memory is bounded by the shared
        // byte budget inside it.
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        let body_budget = Arc::clone(&body_budget);
        tokio::spawn(async move {
            // A failed client connection cannot stop the portal.
            let _ = handle_connection(stream, state, body_budget).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpStream;

    use super::*;
    use crate::tests::{fixture, request};

    /// One loopback connection with `raw` written and no close: the bridge
    /// task handling it stays parked (header or body read) until the
    /// returned stream drops.
    async fn stalled_connection(address: std::net::SocketAddr, raw: &[u8]) -> TcpStream {
        let mut stream = reims_testkit::connect_with_retry(address)
            .await
            .expect("connect");
        stream.write_all(raw).await.expect("write");
        stream
    }

    /// Eight stalled connections (the old connection cap) must not stop a
    /// fresh `/health` request from being accepted and served: the bound
    /// lives in each connection's task, never in front of accept.
    #[tokio::test]
    async fn stalled_header_drips_do_not_starve_health() {
        let served = fixture().await;
        let mut stalled = Vec::new();
        for _ in 0..8 {
            // Partial headers, no terminator: exactly a slowloris.
            stalled.push(
                stalled_connection(
                    served.address,
                    b"GET /health HTTP/1.1\r\nHost: localhost\r\nX-Drip: ",
                )
                .await,
            );
        }
        let response = timeout(
            Duration::from_secs(5),
            request(
                served.address,
                b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
            ),
        )
        .await
        .expect("a new /health connection must be accepted while eight others are stalled");
        assert!(response.contains("200 OK"), "got: {response}");
        drop(stalled);
    }

    /// Eight connections that declared a full-cap body and sent none hold
    /// the whole byte budget; a fresh `/health` request (no body) still
    /// runs, because bodyless requests never acquire budget.
    #[tokio::test]
    async fn stalled_body_uploads_do_not_starve_health() {
        let served = fixture().await;
        let declared = crate::MAX_BODY_BYTES;
        let mut stalled = Vec::new();
        for _ in 0..8 {
            let raw = format!(
                "POST /clipboard.json HTTP/1.1\r\nHost: localhost\r\n\
                 Authorization: Bearer secret\r\nContent-Length: {declared}\r\n\r\n"
            );
            stalled.push(stalled_connection(served.address, raw.as_bytes()).await);
        }
        // Let the eight tasks parse their headers and take the budget.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let response = timeout(
            Duration::from_secs(5),
            request(
                served.address,
                b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
            ),
        )
        .await
        .expect("a bodyless request must not wait for the body budget");
        assert!(response.contains("200 OK"), "got: {response}");
        drop(stalled);
    }

    /// A request that declares a huge body but sends none must not pin a
    /// buffer of the declared size: capacity grows with what is read.
    #[tokio::test]
    async fn buffered_body_does_not_pin_the_declared_length() {
        let declared = 178 * 1024 * 1024;
        let (mut sender, mut receiver) = tokio::io::duplex(1024);
        sender.write_all(b"prefix").await.expect("write");
        drop(sender);
        let body = read_buffered_body(
            &mut receiver,
            Vec::new(),
            declared,
            Instant::now() + Duration::from_secs(60),
        )
        .await
        .expect("short body");
        assert_eq!(body, b"prefix");
        assert!(
            body.capacity() <= body.len() + READ_CHUNK_BYTES,
            "capacity {} pinned the declared {declared}",
            body.capacity()
        );
    }

    /// A past deadline stops the body read immediately instead of waiting
    /// for the per-read timeout.
    #[tokio::test]
    async fn the_request_deadline_bounds_a_dripping_body() {
        let (mut sender, mut receiver) = tokio::io::duplex(64);
        sender.write_all(b"x").await.expect("write");
        let started = Instant::now();
        let error = read_buffered_body(
            &mut receiver,
            Vec::new(),
            1024,
            Instant::now() - Duration::from_millis(1),
        )
        .await
        .expect_err("a past deadline must time out");
        assert!(matches!(error, BridgeError::Timeout));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the deadline must fire before the per-read timeout"
        );
    }
}
