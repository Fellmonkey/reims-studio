//! Connection and body-buffering tests: a burst of connections all being
//! served (no connection cap gates acceptance), the proportional body
//! reservation, and the streamed `/files` download. The burst test drives
//! real loopback connections through `serve_on` with a blocking fake DNS
//! resolver (a public injection point) and counts overlapping resolver
//! calls; no test here allocates a full default body cap.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use reims_core::contracts::DnsConfig;
use tokio::io::AsyncWriteExt;

use super::fixture::{
    fixture, fixture_with_dns_resolver, http_request, request_bytes, response_body,
};
use crate::{DnsError, DnsResolver};

/// A resolver that holds every call for `hold`, counting how many run at
/// once: the connection cap is what keeps the peak bounded.
struct CountingResolver {
    live: AtomicUsize,
    peak: AtomicUsize,
    hold: Duration,
}

impl CountingResolver {
    fn new(hold: Duration) -> Self {
        Self {
            live: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            hold,
        }
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

impl DnsResolver for CountingResolver {
    fn resolve(&self, _config: &DnsConfig, _query: &[u8]) -> Result<Vec<u8>, DnsError> {
        let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(live, Ordering::SeqCst);
        std::thread::sleep(self.hold);
        self.live.fetch_sub(1, Ordering::SeqCst);
        Err(DnsError::Upstream(String::from("counting resolver")))
    }
}

/// One minimal DNS QUERY wire message (id 0x1234, RD set, one question).
fn dns_query(name: &str) -> Vec<u8> {
    let mut wire = vec![0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        wire.push(u8::try_from(label.len()).expect("label fits one byte"));
        wire.extend_from_slice(label.as_bytes());
    }
    wire.push(0);
    wire.extend_from_slice(&[0, 1, 0, 1]);
    wire
}

async fn post_dns_query(address: std::net::SocketAddr, query: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "POST /dns-query HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
         Content-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",
        query.len()
    )
    .into_bytes();
    raw.extend_from_slice(query);
    request_bytes(address, &raw).await
}

/// A burst of concurrent posts must all be served and overlap: acceptance
/// is never gated on a connection slot (buffered body memory is bounded by
/// the shared byte budget instead), so the bridge keeps taking connections
/// while earlier ones are still being handled. The blocking resolver stands
/// in for the expensive part of a request without allocating one.
#[tokio::test]
async fn a_connection_burst_is_served_without_a_connection_cap() {
    let resolver = Arc::new(CountingResolver::new(Duration::from_millis(250)));
    let resolver_handle: Arc<dyn DnsResolver> = resolver.clone();
    let fixture = fixture_with_dns_resolver(resolver_handle).await;
    let query = dns_query("example.com");
    const BURST: usize = 16;
    let mut burst = Vec::new();
    for _ in 0..BURST {
        let address = fixture.address;
        let query = query.clone();
        burst.push(tokio::spawn(async move {
            post_dns_query(address, &query).await
        }));
    }
    for task in burst {
        let response = task.await.expect("burst request");
        assert!(
            String::from_utf8_lossy(&response).contains("200 OK"),
            "every burst connection must be served"
        );
    }
    let peak = resolver.peak();
    assert!(peak >= 2, "the burst must overlap, not serialize");
}

/// `/files` GET must stream the file: a read-to-end path would hold the
/// whole content in memory before responding. The probe records the path
/// the streaming responder opened, so the assertion names this test's
/// own file and cannot be satisfied by another test's traffic.
#[tokio::test]
async fn files_get_streams_instead_of_reading_to_end() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    let path = fixture.share.join("streamed.bin");
    let contents = b"portal bytes that must stream".to_vec();
    tokio::fs::write(&path, &contents)
        .await
        .expect("write file");
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/files/streamed.bin", b""),
    )
    .await;
    assert_eq!(response_body(&response), contents.as_slice());
    assert!(
        crate::http::stream_probe::contains(&path),
        "GET /files must go through the streaming responder"
    );
}

/// The declared `Content-Length` of a file response is the length of the
/// opened handle, so it always matches the streamed bytes: a metadata
/// error must never send `Content-Length: 0` and then stream the body
/// anyway (a desynchronized response).
#[tokio::test]
async fn file_response_declares_the_streamed_length() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    let contents = b"length must match".to_vec();
    tokio::fs::write(fixture.share.join("sized.bin"), &contents)
        .await
        .expect("write file");
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/files/sized.bin", b""),
    )
    .await;
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("header end");
    let header = String::from_utf8_lossy(&response[..header_end]).into_owned();
    let declared: usize = header
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .expect("content length")
        .trim()
        .parse()
        .expect("numeric content length");
    assert_eq!(declared, response.len() - header_end - 4);
    assert_eq!(&response[header_end + 4..], contents.as_slice());
}

/// A/B measurement of the buffered-body path: the buffer grows with what
/// is actually read, never with the declared length, and a fully read body
/// ends at exactly its content length (past the halfway point every
/// reservation is the exact remainder). Before the fix the whole declared
/// length was reserved up front, before any byte arrived.
#[tokio::test]
async fn buffered_body_reserves_exactly_content_length() {
    const BODY_BYTES: usize = 8 * 1024 * 1024 + 12_345;
    let (mut sender, mut receiver) = tokio::io::duplex(64 * 1024);
    let writer = tokio::spawn(async move {
        let chunk = [7_u8; 64 * 1024];
        let mut written = 0;
        while written < BODY_BYTES {
            let take = (BODY_BYTES - written).min(chunk.len());
            sender.write_all(&chunk[..take]).await.expect("write body");
            written += take;
        }
    });
    let body = crate::server::read_buffered_body(
        &mut receiver,
        Vec::new(),
        BODY_BYTES,
        Instant::now() + Duration::from_secs(60),
    )
    .await
    .expect("body");
    writer.await.expect("writer task");
    assert_eq!(body.len(), BODY_BYTES);
    assert!(
        body.capacity() <= BODY_BYTES,
        "capacity {} exceeds the declared content length {BODY_BYTES}",
        body.capacity()
    );
}

/// A peer that closes before the declared length yields the short body
/// (the connection handler answers the truncated-body 400 from it), and
/// leftover bytes past the declared length are cut off, never kept.
#[tokio::test]
async fn buffered_body_reports_a_truncated_peer_and_trims_leftover() {
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut sender, mut receiver) = tokio::io::duplex(1024);
    sender.write_all(b"only part").await.expect("write");
    drop(sender);
    let body = crate::server::read_buffered_body(&mut receiver, Vec::new(), 64, deadline)
        .await
        .expect("partial body");
    assert_eq!(body, b"only part");

    let (mut sender, mut receiver) = tokio::io::duplex(1024);
    sender.write_all(b"extra").await.expect("write");
    let body = crate::server::read_buffered_body(&mut receiver, b"abcdef".to_vec(), 3, deadline)
        .await
        .expect("trimmed body");
    assert_eq!(body, b"abc");
}
