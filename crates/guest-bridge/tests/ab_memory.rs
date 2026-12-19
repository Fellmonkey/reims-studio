//! A/B measurement tests for the streaming and clipboard memory fixes.
//!
//! These tests assert correctness only; the numbers they print are the
//! A/B record. The allocator counter is process-wide, so run one test at
//! a time (and no other test binary concurrently) for clean peaks:
//!
//! ```text
//! cargo test -p reims-guest-bridge --test ab_memory --locked -- --nocapture --test-threads=1
//! ```
//!
//! The slow-client DAV GET test is `#[ignore]`d because it takes over
//! ten seconds by design; run it with `--ignored` for the timeout A/B.

#![expect(
    clippy::expect_used,
    reason = "integration test harness: an unexpected setup or I/O error must fail the test loudly"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use reims_guest_bridge::{BridgeConfig, serve_on};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Process-wide live allocation counter and high-water mark, so each
/// measurement prints how many bytes the request path held at its peak.
struct CountingAllocator;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn note_allocation(size: usize) {
    let allocated = ALLOCATED.fetch_add(size, Ordering::Relaxed) + size;
    PEAK.fetch_max(allocated, Ordering::Relaxed);
}

fn note_deallocation(size: usize) {
    // Every deallocation pairs with an allocation this process made
    // through the global allocator, so the counter never underflows.
    ALLOCATED.fetch_sub(size, Ordering::Relaxed);
}

#[expect(
    unsafe_code,
    reason = "GlobalAlloc is an unsafe trait; this test-only wrapper only counts allocation sizes around System"
)]
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            note_allocation(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        note_deallocation(layout.size());
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() {
            note_deallocation(layout.size());
            note_allocation(new_size);
        }
        new_pointer
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn reset_peak() {
    PEAK.store(ALLOCATED.load(Ordering::Relaxed), Ordering::Relaxed);
}

fn peak_bytes() -> usize {
    PEAK.load(Ordering::Relaxed)
}

fn mib(bytes: usize) -> usize {
    bytes / (1024 * 1024)
}

struct Bridge {
    _directory: tempfile::TempDir,
    address: SocketAddr,
    share: PathBuf,
    server: tokio::task::JoinHandle<Result<(), reims_guest_bridge::BridgeError>>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn bridge() -> Bridge {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    let config = BridgeConfig::new(0, "secret", share.clone());
    let server = tokio::spawn(serve_on(listener, config));
    Bridge {
        _directory: directory,
        address,
        share,
        server,
    }
}

fn http_request(method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

/// Sends `raw`, then drains the response in fixed 64 KiB reads so the
/// client side never accumulates the body. Returns the response length.
async fn stream_request(address: SocketAddr, raw: &[u8]) -> usize {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream.write_all(raw).await.expect("write");
    drain_response(&mut stream).await
}

async fn drain_response(stream: &mut TcpStream) -> usize {
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = 0;
    loop {
        let read = stream.read(&mut buffer).await.expect("read");
        if read == 0 {
            return total;
        }
        total += read;
    }
}

#[tokio::test]
async fn ab_dav_get_64_mib() {
    let bridge = bridge().await;
    tokio::fs::create_dir_all(&bridge.share)
        .await
        .expect("share dir");
    let payload = vec![0x5a_u8; 64 * 1024 * 1024];
    tokio::fs::write(bridge.share.join("big.bin"), &payload)
        .await
        .expect("big file");
    drop(payload);

    let raw = http_request("GET", "/dav/big.bin", b"");
    reset_peak();
    let started = Instant::now();
    let response_bytes = stream_request(bridge.address, &raw).await;
    let elapsed = started.elapsed();
    let peak = peak_bytes();
    println!(
        "AB dav_get_64_mib elapsed={elapsed:?} peak={} MiB response={} MiB",
        mib(peak),
        mib(response_bytes)
    );
    assert!(
        response_bytes > 64 * 1024 * 1024,
        "the whole file must come back: {response_bytes} bytes"
    );
}

#[tokio::test]
async fn ab_dav_put_64_mib() {
    let bridge = bridge().await;
    const PAYLOAD: usize = 64 * 1024 * 1024;
    let chunk = [0x33_u8; 64 * 1024];
    let header = format!(
        "PUT /dav/upload.bin HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {PAYLOAD}\r\n\r\n"
    );
    let mut stream = TcpStream::connect(bridge.address).await.expect("connect");

    reset_peak();
    let started = Instant::now();
    stream.write_all(header.as_bytes()).await.expect("header");
    let mut sent = 0;
    while sent < PAYLOAD {
        let take = (PAYLOAD - sent).min(chunk.len());
        stream.write_all(&chunk[..take]).await.expect("body");
        sent += take;
    }
    let response_bytes = drain_response(&mut stream).await;
    let elapsed = started.elapsed();
    let peak = peak_bytes();
    drop(stream);
    println!(
        "AB dav_put_64_mib elapsed={elapsed:?} peak={} MiB response={} bytes",
        mib(peak),
        response_bytes
    );
    let written = tokio::fs::metadata(bridge.share.join("upload.bin"))
        .await
        .expect("uploaded file")
        .len();
    assert_eq!(written, PAYLOAD as u64, "every byte must land on disk");
}

/// One `POST /clipboard.json` of a 128 MiB body (96 MiB decoded payload),
/// then the meta GET that reads the stored payload back. The client
/// streams the base64 body in aligned chunks, so the peak belongs to the
/// server side alone.
#[tokio::test]
async fn ab_clipboard_json_128_mib_body() {
    const DECODED: usize = 96 * 1024 * 1024;
    const CHUNK: usize = 3 * 64 * 1024;
    const PREFIX: &str = r#"{"kind":"files","files":[{"name":"big.bin","data_base64":""#;
    const SUFFIX: &str = r#""}]}"#;
    let encoded_len = DECODED / 3 * 4;
    let content_length = PREFIX.len() + encoded_len + SUFFIX.len();
    let header = format!(
        "POST /clipboard.json HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {content_length}\r\n\r\n"
    );
    let bridge = bridge().await;
    let zeros = vec![0_u8; CHUNK];
    let mut stream = TcpStream::connect(bridge.address).await.expect("connect");

    reset_peak();
    let started = Instant::now();
    stream.write_all(header.as_bytes()).await.expect("header");
    stream
        .write_all(PREFIX.as_bytes())
        .await
        .expect("json prefix");
    for _ in 0..(DECODED / CHUNK) {
        let encoded = reims_guest_bridge::base64_encode(&zeros);
        stream
            .write_all(encoded.as_bytes())
            .await
            .expect("encoded chunk");
    }
    stream
        .write_all(SUFFIX.as_bytes())
        .await
        .expect("json suffix");
    let response_bytes = drain_response(&mut stream).await;
    let post_elapsed = started.elapsed();
    let post_peak = peak_bytes();
    drop(stream);
    println!(
        "AB clipboard_json_post_128_mib elapsed={post_elapsed:?} peak={} MiB response={} bytes",
        mib(post_peak),
        response_bytes
    );

    // The stored payload is now ~96 MiB. Serving its meta must not clone
    // the payload bytes under the lock.
    reset_peak();
    let started = Instant::now();
    let meta_bytes =
        stream_request(bridge.address, &http_request("GET", "/clipboard/meta", b"")).await;
    let meta_elapsed = started.elapsed();
    let meta_peak = peak_bytes();
    println!(
        "AB clipboard_meta_after_128_mib elapsed={meta_elapsed:?} peak={} MiB response={} bytes",
        mib(meta_peak),
        meta_bytes
    );

    // The bytes GET is the other clone-under-the-lock path: it used to
    // copy the whole stored file out while holding the clipboard lock.
    reset_peak();
    let started = Instant::now();
    let bytes_response = stream_request(
        bridge.address,
        &http_request("GET", "/clipboard/bytes/1/big.bin", b""),
    )
    .await;
    let bytes_elapsed = started.elapsed();
    let bytes_peak = peak_bytes();
    println!(
        "AB clipboard_bytes_get_after_128_mib elapsed={bytes_elapsed:?} peak={} MiB response={} MiB",
        mib(bytes_peak),
        mib(bytes_response)
    );
    assert!(
        bytes_response > DECODED,
        "the stored bytes must come back: {bytes_response}"
    );
}

/// The old `respond_file` bounded the entire copy with one request
/// timeout, so a client that reads slowly but steadily lost the
/// connection after ten seconds. The new loop bounds each read/write
/// instead. Ignored by default: it takes over ten seconds by design.
#[tokio::test]
#[ignore = "slow by design (over ten seconds): run with --ignored for the timeout A/B"]
async fn ab_dav_get_slow_client_outlives_one_request_timeout() {
    let bridge = bridge().await;
    tokio::fs::create_dir_all(&bridge.share)
        .await
        .expect("share dir");
    let payload = vec![0x5a_u8; 64 * 1024 * 1024];
    tokio::fs::write(bridge.share.join("big.bin"), &payload)
        .await
        .expect("big file");
    drop(payload);

    let raw = http_request("GET", "/dav/big.bin", b"");
    let mut stream = TcpStream::connect(bridge.address).await.expect("connect");
    stream.write_all(&raw).await.expect("write");
    let started = Instant::now();
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut total = 0;
    let mut since_sleep = 0;
    loop {
        let read = match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        total += read;
        since_sleep += read;
        if since_sleep >= 1024 * 1024 {
            since_sleep = 0;
            // 250 ms per MiB: ~16 s for the file, every pause far below
            // the 10 s request timeout.
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    println!(
        "AB dav_get_slow_client elapsed={:?} after={} MiB",
        started.elapsed(),
        mib(total)
    );
    assert!(
        total > 64 * 1024 * 1024,
        "slow but progressing GET was cut short at {total} bytes"
    );
}
