use super::{
    ContentRange, ResumableSpec, ResumeMeta, copy_body, download_resumable_verified,
    parse_content_range, publish_verified, resume_meta_path, write_resume_meta,
};
use crate::error::{AppError, AppResult};
use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One request recorded by the fake download server.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedRequest {
    path: String,
    range: Option<String>,
    user_agent: Option<String>,
    head: String,
}

/// Fake loopback HTTP server: reads one request head per connection,
/// records it, and lets the test's handler write the raw response
/// (always `Connection: close`, so no pooled dead sockets).
struct FakeServer {
    url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    done: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeServer {
    fn snapshot(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn finish(mut self) -> Vec<RecordedRequest> {
        self.done.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("fake server thread");
        }
        self.snapshot()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

fn start_server<F>(mut handler: F) -> FakeServer
where
    F: FnMut(&RecordedRequest, usize, &str, &mut TcpStream) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("fake server listener");
    let address = listener.local_addr().expect("fake server address");
    let base = format!("http://{address}");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(AtomicBool::new(false));
    let server_requests = Arc::clone(&requests);
    let server_done = Arc::clone(&done);
    let server_base = base.clone();
    let handle = std::thread::spawn(move || {
        while !server_done.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .expect("read timeout");
                    let mut buffered: Vec<u8> = Vec::new();
                    let mut chunk = [0_u8; 1024];
                    let head_end = loop {
                        if let Some(at) =
                            buffered.windows(4).position(|window| window == b"\r\n\r\n")
                        {
                            break Some(at + 4);
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) => break None,
                            Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) =>
                            {
                                if server_done.load(Ordering::Relaxed) {
                                    break None;
                                }
                            }
                            Err(_) => break None,
                        }
                    };
                    let Some(head_end) = head_end else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&buffered[..head_end]).into_owned();
                    let path = head
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    let recorded = RecordedRequest {
                        path,
                        range: header_value(&head, "range"),
                        user_agent: header_value(&head, "user-agent"),
                        head,
                    };
                    let index = {
                        let mut locked = server_requests.lock().expect("requests lock");
                        let index = locked.len();
                        locked.push(recorded.clone());
                        index
                    };
                    handler(&recorded, index, &server_base, &mut stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("fake server accept failed: {error}"),
            }
        }
    });
    FakeServer {
        url: format!("{base}/file"),
        requests,
        done,
        handle: Some(handle),
    }
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

fn range_start(recorded: &RecordedRequest) -> Option<u64> {
    recorded
        .range
        .as_deref()
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.strip_suffix('-'))
        .and_then(|value| value.parse().ok())
}

fn response_head(status: &str, declared_len: usize, extra: &[(&str, &str)]) -> String {
    let mut head =
        format!("HTTP/1.1 {status}\r\nContent-Length: {declared_len}\r\nConnection: close\r\n");
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head
}

fn write_response(stream: &mut TcpStream, status: &str, extra: &[(&str, &str)], body: &[u8]) {
    let head = response_head(status, body.len(), extra);
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Announces `declared_len` bytes but sends only `partial`, then the
/// handler returning closes the socket: the client sees a cut body.
fn write_truncated(
    stream: &mut TcpStream,
    status: &str,
    extra: &[(&str, &str)],
    declared_len: usize,
    partial: &[u8],
) {
    let head = response_head(status, declared_len, extra);
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(partial);
    let _ = stream.flush();
}

/// Range-aware responder: `206` for a satisfiable `Range`, `416`
/// (with `bytes */total`) past the end, `200` without one.
fn respond_range_aware(stream: &mut TcpStream, recorded: &RecordedRequest, body: &[u8]) {
    match range_start(recorded) {
        Some(start) if usize::try_from(start).unwrap_or(usize::MAX) >= body.len() => {
            let claimed = format!("bytes */{}", body.len());
            write_response(
                stream,
                "416 Range Not Satisfiable",
                &[("Content-Range", claimed.as_str())],
                &[],
            );
        }
        Some(start) => {
            let start = usize::try_from(start).unwrap_or(usize::MAX);
            let claimed = format!("bytes {start}-{}/{}", body.len() - 1, body.len());
            write_response(
                stream,
                "206 Partial Content",
                &[("Content-Range", claimed.as_str())],
                &body[start..],
            );
        }
        None => write_response(stream, "200 OK", &[], body),
    }
}

fn loopback_download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(5)))
        .https_only(false)
        .http_status_as_error(false)
        .build()
        .into()
}

fn run_download(
    spec: ResumableSpec<'_>,
    downloaded: &AtomicU64,
    total: Option<&AtomicU64>,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(usize),
    sha: &str,
) -> AppResult<()> {
    let agent = loopback_download_agent();
    download_resumable_verified(
        &agent,
        spec,
        downloaded,
        total,
        cancel,
        &mut on_chunk,
        |path| {
            reims_engine_mgr::verify_archive(path, sha)
                .map_err(|error| AppError::Task(error.to_string()))
        },
    )
}

fn test_spec<'a>(
    url: &'a str,
    partial: &'a Path,
    dest: &'a Path,
    sha: &'a str,
    total: u64,
    user_agent: Option<&'a str>,
) -> ResumableSpec<'a> {
    ResumableSpec {
        url,
        partial,
        dest,
        expected_total: total,
        expected_sha256: sha,
        user_agent,
    }
}

fn test_paths(directory: &Path) -> (PathBuf, PathBuf) {
    (
        directory.join("asset.bin.part"),
        directory.join("asset.bin"),
    )
}

fn test_body(len: usize) -> Vec<u8> {
    (0..len)
        .map(|index| u8::try_from((index * 31 + 7) % 251).unwrap_or(0))
        .collect()
}

fn len_u64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(0)
}

fn seed_meta(partial: &Path, url: &str, sha: &str, total: u64) {
    write_resume_meta(
        partial,
        &ResumeMeta {
            url: url.to_owned(),
            sha256: sha.to_owned(),
            total,
        },
    )
    .expect("seed meta");
}

#[test]
fn publish_verified_moves_a_verified_partial_into_place() {
    let directory = tempfile::tempdir().expect("temp dir");
    let partial = directory.path().join("a.tar.zst.part");
    let dest = directory.path().join("a.tar.zst");
    std::fs::write(&partial, b"archive").expect("write partial");
    std::fs::write(&dest, b"stale").expect("write stale dest");

    publish_verified(&partial, &dest, |path| {
        assert_eq!(std::fs::read(path).expect("read partial"), b"archive");
        Ok(())
    })
    .expect("publish verified partial");

    assert_eq!(std::fs::read(&dest).expect("read dest"), b"archive");
    assert!(!partial.exists(), "partial was renamed away");
}

#[test]
fn publish_verified_failure_leaves_dest_and_partial_untouched() {
    let directory = tempfile::tempdir().expect("temp dir");
    let partial = directory.path().join("a.tar.zst.part");
    let dest = directory.path().join("a.tar.zst");
    std::fs::write(&partial, b"corrupt").expect("write partial");
    std::fs::write(&dest, b"previous good").expect("write dest");

    let error = publish_verified(&partial, &dest, |_| {
        Err(AppError::Task(String::from("hash mismatch")))
    })
    .expect_err("failed verification must not publish");

    assert_eq!(error.to_string(), "hash mismatch");
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        b"previous good",
        "dest must keep the earlier download"
    );
    assert_eq!(
        std::fs::read(&partial).expect("read partial"),
        b"corrupt",
        "partial stays for inspection/retry, like catalog installs"
    );
}

#[test]
fn cancelled_display_matches_the_legacy_message() {
    assert_eq!(AppError::Cancelled.to_string(), "cancelled by user");
}

#[test]
fn parse_content_range_table() {
    let valid = [
        (
            "bytes 0-99/500",
            Some(ContentRange::Bytes {
                start: 0,
                end: 99,
                total: Some(500),
            }),
        ),
        (
            "bytes 500-999/1000",
            Some(ContentRange::Bytes {
                start: 500,
                end: 999,
                total: Some(1000),
            }),
        ),
        (
            "bytes 0-0/1",
            Some(ContentRange::Bytes {
                start: 0,
                end: 0,
                total: Some(1),
            }),
        ),
        (
            "bytes 10-19/*",
            Some(ContentRange::Bytes {
                start: 10,
                end: 19,
                total: None,
            }),
        ),
        (
            "bytes 0-18446744073709551615/*",
            Some(ContentRange::Bytes {
                start: 0,
                end: u64::MAX,
                total: None,
            }),
        ),
        (
            "bytes */500",
            Some(ContentRange::Unsatisfied { total: Some(500) }),
        ),
        ("bytes */*", Some(ContentRange::Unsatisfied { total: None })),
        (
            "  bytes 1-2/3  ",
            Some(ContentRange::Bytes {
                start: 1,
                end: 2,
                total: Some(3),
            }),
        ),
        (
            "BYTES 1-2/3",
            Some(ContentRange::Bytes {
                start: 1,
                end: 2,
                total: Some(3),
            }),
        ),
    ];
    for (raw, expected) in valid {
        assert_eq!(parse_content_range(raw), expected, "{raw:?}");
    }
    for garbage in [
        "",
        "bytes",
        "bytes 0-99",
        "bytes 0-99/",
        "bytes */",
        "bytes -99/500",
        "bytes 99-0/500",
        "bytes 0-99/99",
        "bytes 0-99/0",
        "items 0-99/500",
        "bytes 0-99/500/1",
        "bytes a-b/500",
        "bytes 0-b/500",
        "bytes 0-99/500x",
        "bytes 0--99/500",
        "bytes 0-99/-1",
        "bytes 0-99/18446744073709551616",
        "bytes 18446744073709551616-99/500",
        "bytes 0-18446744073709551616/500",
        "bytes */18446744073709551616",
        "bytes 0-99/99999999999999999999999",
    ] {
        assert_eq!(parse_content_range(garbage), None, "{garbage:?}");
    }
}

#[test]
fn copy_body_max_total_refuses_a_chunk_beyond_the_total() {
    let directory = tempfile::tempdir().expect("temp dir");
    let partial = directory.path().join("asset.bin.part");
    let mut file = std::fs::File::create(&partial).expect("create part");
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);
    let mut reader = Cursor::new(b"0123456789".to_vec());
    let error = copy_body(&mut reader, &mut file, &downloaded, 5, &cancel, |_| {})
        .expect_err("a chunk past max_total must be refused");
    assert_eq!(
        error.to_string(),
        "download failed: body exceeds expected size"
    );
    drop(file);
    assert_eq!(downloaded.load(Ordering::Relaxed), 0);
    assert_eq!(std::fs::read(&partial).expect("read part"), b"");
}

#[test]
fn fresh_200_download_publishes_and_cleans_partial_and_meta() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&dest, b"stale").expect("seed stale dest");
    let downloaded = AtomicU64::new(999);
    let total_atomic = AtomicU64::new(999);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        Some(&total_atomic),
        &cancel,
        |_| {},
        &sha,
    )
    .expect("fresh download");

    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range, None);
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    assert!(!partial.exists(), "partial was renamed away");
    assert!(!resume_meta_path(&partial).exists(), "meta was removed");
    assert_eq!(downloaded.load(Ordering::Relaxed), total);
    assert_eq!(total_atomic.load(Ordering::Relaxed), total);
}

#[test]
fn resume_206_appends_to_the_seeded_prefix() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let downloaded = Arc::new(AtomicU64::new(999));
    let seen_at_request = Arc::new(Mutex::new(Vec::new()));
    let server = start_server({
        let body = body.clone();
        let downloaded = Arc::clone(&downloaded);
        let seen_at_request = Arc::clone(&seen_at_request);
        move |recorded, _index, _base, stream| {
            seen_at_request
                .lock()
                .expect("seen lock")
                .push(downloaded.load(Ordering::Relaxed));
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed prefix");
    seed_meta(&partial, &server.url, &sha, total);
    let total_atomic = AtomicU64::new(999);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(
            &server.url,
            &partial,
            &dest,
            &sha,
            total,
            Some("reims-studio"),
        ),
        &downloaded,
        Some(&total_atomic),
        &cancel,
        |_| {},
        &sha,
    )
    .expect("resumed download");

    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
    assert_eq!(requests[0].user_agent.as_deref(), Some("reims-studio"));
    assert!(
        requests[0]
            .head
            .to_ascii_lowercase()
            .contains("accept-encoding: identity"),
        "identity encoding must be requested: {}",
        requests[0].head
    );
    assert_eq!(
        *seen_at_request.lock().expect("seen lock"),
        vec![400],
        "downloaded must be seeded with the partial size before the request"
    );
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    assert!(!partial.exists());
    assert!(!resume_meta_path(&partial).exists());
    assert_eq!(downloaded.load(Ordering::Relaxed), total);
    assert_eq!(total_atomic.load(Ordering::Relaxed), total);
}

#[test]
fn ignore_range_200_restarts_the_download_from_scratch() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |_recorded, _index, _base, stream| {
            write_response(stream, "200 OK", &[], &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed prefix");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(999);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("range-ignoring download");

    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        body,
        "a 200 must replace the seeded prefix, not append to it"
    );
    assert_eq!(
        downloaded.load(Ordering::Relaxed),
        total,
        "the counter resets on a 200, it does not keep the resumed offset"
    );
}

#[test]
fn range_416_beyond_the_total_discards_and_fetches_fresh() {
    let body = test_body(1000);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    let mut seeded = body.clone();
    seeded.extend_from_slice(b"extra-extra");
    let have = len_u64(&seeded);
    std::fs::write(&partial, &seeded).expect("seed oversized partial");
    // Unknown total on both sides: only the 416 can reveal have > total.
    seed_meta(&partial, &server.url, &sha, 0);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, 0, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("416 discard then fresh download");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].range, Some(format!("bytes={have}-")));
    assert_eq!(requests[1].range, None, "the retry is a fresh download");
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn range_416_at_the_total_verifies_without_a_body() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body).expect("seed complete partial");
    seed_meta(&partial, &server.url, &sha, 0);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, 0, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("416 at the total verifies the seeded bytes");

    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range, Some(format!("bytes={total}-")));
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    assert!(!partial.exists());
    assert!(!resume_meta_path(&partial).exists());
}

#[test]
fn repeated_416_after_a_fresh_restart_is_an_error() {
    let body = test_body(1000);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        move |_recorded, _index, _base, stream| {
            write_response(
                stream,
                "416 Range Not Satisfiable",
                &[("Content-Range", "bytes */1000")],
                &[],
            );
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed prefix");
    seed_meta(&partial, &server.url, &sha, 0);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    let error = run_download(
        test_spec(&server.url, &partial, &dest, &sha, 0, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect_err("a second 416 must fail");

    let requests = server.finish();
    assert_eq!(error.to_string(), "download failed: http status: 416");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].range, None);
    assert!(
        !partial.exists(),
        "the mismatch discard removed the partial"
    );
    assert!(!resume_meta_path(&partial).exists());
}

#[test]
fn cut_body_first_attempt_then_resume_completes() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let half = body.len() / 2;
    let server = start_server({
        let body = body.clone();
        move |recorded, index, _base, stream| {
            if index == 0 {
                write_truncated(stream, "200 OK", &[], body.len(), &body[..half]);
            } else {
                respond_range_aware(stream, recorded, &body);
            }
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the retry resumes the cut body");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].range, Some(format!("bytes={half}-")));
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn body_cut_at_absolute_half_every_time_fails_after_three_then_resumes() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let half = body.len() / 2;
    let truncate = Arc::new(AtomicBool::new(true));
    let server = start_server({
        let body = body.clone();
        let truncate = Arc::clone(&truncate);
        move |recorded, _index, _base, stream| {
            if truncate.load(Ordering::Relaxed) {
                match range_start(recorded) {
                    Some(start) => {
                        let start = usize::try_from(start).unwrap_or(usize::MAX);
                        let claimed = format!("bytes {start}-{}/{}", body.len() - 1, body.len());
                        let sent_end = half.min(body.len());
                        let partial = if start < sent_end {
                            &body[start..sent_end]
                        } else {
                            &[]
                        };
                        write_truncated(
                            stream,
                            "206 Partial Content",
                            &[("Content-Range", claimed.as_str())],
                            body.len() - start.min(body.len()),
                            partial,
                        );
                    }
                    None => {
                        write_truncated(stream, "200 OK", &[], body.len(), &body[..half]);
                    }
                }
            } else {
                respond_range_aware(stream, recorded, &body);
            }
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    let error = run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect_err("three cut attempts must fail");
    assert!(
        !matches!(error, AppError::Cancelled),
        "a cut body is transient, not a cancel: {error:?}"
    );
    assert_eq!(server.snapshot().len(), 3, "three HTTP attempts");
    assert_eq!(
        std::fs::metadata(&partial).expect("partial").len(),
        u64::try_from(half).unwrap_or(0),
        "the half that arrived stays in the partial"
    );
    assert!(
        resume_meta_path(&partial).exists(),
        "the sidecar survives transient failures"
    );
    assert!(!dest.exists());

    truncate.store(false, Ordering::Relaxed);
    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the second invocation resumes to 100%");

    let requests = server.finish();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[3].range, Some(format!("bytes={half}-")));
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn sha_mismatch_on_a_resumed_garbage_prefix_fetches_fresh_once() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, vec![b'X'; 400]).expect("seed garbage prefix");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the fresh retry after a resumed mismatch succeeds");

    let requests = server.finish();
    assert_eq!(requests.len(), 2, "one resume attempt + one fresh attempt");
    assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
    assert_eq!(requests[1].range, None);
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    assert!(!resume_meta_path(&partial).exists());
}

#[test]
fn sha_mismatch_on_a_fresh_download_errors_and_cleans_up() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        move |_recorded, _index, _base, stream| {
            write_response(stream, "200 OK", &[], &vec![b'!'; 1000]);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&dest, b"previous good").expect("seed dest");
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    let error = run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect_err("a fresh mismatch must not be retried");

    let requests = server.finish();
    assert!(
        error.to_string().contains("SHA256 mismatch"),
        "the verify text must reach the caller: {error}"
    );
    assert!(error.to_string().contains(&sha), "{error}");
    assert_eq!(requests.len(), 1);
    assert!(!partial.exists(), "a mismatch discards the partial");
    assert!(!resume_meta_path(&partial).exists(), "and its sidecar");
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        b"previous good",
        "the destination is untouched"
    );
}

#[test]
fn meta_mismatch_partial_is_foreign_and_never_sends_range() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    for case in ["sha", "url", "total"] {
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        let meta = match case {
            "sha" => ResumeMeta {
                url: server.url.clone(),
                sha256: "0".repeat(64),
                total,
            },
            "url" => ResumeMeta {
                url: String::from("http://127.0.0.1:1/other"),
                sha256: sha.clone(),
                total,
            },
            _ => ResumeMeta {
                url: server.url.clone(),
                sha256: sha.clone(),
                total: total + 1,
            },
        };
        write_resume_meta(&partial, &meta).expect("seed mismatched meta");
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("a foreign partial falls back to a fresh download");

        let requests = server.finish();
        assert_eq!(requests.len(), 1, "{case}");
        assert_eq!(
            requests[0].range, None,
            "{case}: no Range may be sent for a foreign partial"
        );
        assert_eq!(std::fs::read(&dest).expect("read dest"), body, "{case}");
    }
}

#[test]
fn legacy_partial_without_meta_fetches_fresh() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed legacy prefix");
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("a partial without a sidecar cannot be trusted");

    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range, None);
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn complete_partial_shortcut_skips_http_entirely() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body).expect("seed complete partial");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(999);
    let total_atomic = AtomicU64::new(999);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        Some(&total_atomic),
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the shortcut publishes the complete partial");

    let requests = server.finish();
    assert!(requests.is_empty(), "not one request may be sent");
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    assert!(!partial.exists());
    assert!(!resume_meta_path(&partial).exists());
    assert_eq!(downloaded.load(Ordering::Relaxed), total);
    assert_eq!(total_atomic.load(Ordering::Relaxed), total);
}

#[test]
fn complete_corrupt_partial_shortcut_discards_and_fetches_fresh() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, _base, stream| {
            respond_range_aware(stream, recorded, &body);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, vec![b'X'; 1000]).expect("seed corrupt complete partial");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the fresh download after the shortcut mismatch succeeds");

    let requests = server.finish();
    assert_eq!(requests.len(), 1, "only the fresh download uses HTTP");
    assert_eq!(requests[0].range, None);
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn cancel_mid_stream_keeps_partial_and_meta_then_resumes() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let half = body.len() / 2;
    let server = start_server({
        let body = body.clone();
        move |recorded, index, _base, stream| {
            if index == 0 {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body[..half]);
                let _ = stream.flush();
                std::thread::sleep(Duration::from_millis(300));
                let _ = stream.write_all(&body[half..]);
                let _ = stream.flush();
            } else {
                respond_range_aware(stream, recorded, &body);
            }
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    let downloaded = AtomicU64::new(0);
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_in_chunk = Arc::clone(&cancel);
    let mut first_chunk = true;

    let error = run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        move |_read| {
            if first_chunk {
                first_chunk = false;
                cancel_in_chunk.store(true, Ordering::Relaxed);
            }
        },
        &sha,
    )
    .expect_err("the cancel must stop the stream");
    assert!(
        matches!(error, AppError::Cancelled),
        "cancel must surface the typed variant, got {error:?}"
    );
    assert_eq!(
        std::fs::metadata(&partial).expect("partial").len(),
        u64::try_from(half).unwrap_or(0)
    );
    assert!(
        resume_meta_path(&partial).exists(),
        "a cancel keeps the sidecar for the next attempt"
    );
    assert!(!dest.exists());

    cancel.store(false, Ordering::Relaxed);
    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the retry resumes after the cancel");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].range, None);
    assert_eq!(requests[1].range, Some(format!("bytes={half}-")));
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn content_range_with_a_foreign_start_discards_and_fetches_fresh() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, index, _base, stream| {
            if index == 0 {
                let claimed = format!("bytes 0-{}/{}", body.len() - 1, body.len());
                write_response(
                    stream,
                    "206 Partial Content",
                    &[("Content-Range", claimed.as_str())],
                    &body[400..],
                );
            } else {
                respond_range_aware(stream, recorded, &body);
            }
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed prefix");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("a foreign Content-Range restarts fresh");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
    assert_eq!(requests[1].range, None);
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn bogus_content_range_discards_and_fetches_fresh() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, index, _base, stream| {
            if index == 0 {
                write_response(
                    stream,
                    "206 Partial Content",
                    &[("Content-Range", "bytes banana")],
                    &body[400..],
                );
            } else {
                respond_range_aware(stream, recorded, &body);
            }
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed prefix");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("an unparseable Content-Range restarts fresh");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].range, None);
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn redirect_preserves_the_range_header_to_the_second_hop() {
    let body = test_body(1000);
    let total = len_u64(&body);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        let body = body.clone();
        move |recorded, _index, base, stream| {
            if recorded.path == "/file" {
                let location = format!("{base}/file2");
                write_response(stream, "302 Found", &[("Location", location.as_str())], &[]);
            } else {
                respond_range_aware(stream, recorded, &body);
            }
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    std::fs::write(&partial, &body[..400]).expect("seed prefix");
    seed_meta(&partial, &server.url, &sha, total);
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    run_download(
        test_spec(&server.url, &partial, &dest, &sha, total, None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect("the redirect target serves the remainder");

    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/file");
    assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
    assert_eq!(requests[1].path, "/file2");
    assert_eq!(
        requests[1].range.as_deref(),
        Some("bytes=400-"),
        "the Range header must survive the redirect"
    );
    assert_eq!(std::fs::read(&dest).expect("read dest"), body);
}

#[test]
fn http_error_status_uses_the_status_code_text() {
    let body = test_body(1000);
    let sha = reims_testkit::sha256(&body);
    let server = start_server({
        move |_recorded, _index, _base, stream| {
            write_response(stream, "404 Not Found", &[], &[]);
        }
    });
    let directory = tempfile::tempdir().expect("temp dir");
    let (partial, dest) = test_paths(directory.path());
    let downloaded = AtomicU64::new(0);
    let cancel = AtomicBool::new(false);

    let error = run_download(
        test_spec(&server.url, &partial, &dest, &sha, len_u64(&body), None),
        &downloaded,
        None,
        &cancel,
        |_| {},
        &sha,
    )
    .expect_err("a 404 must fail");

    let requests = server.finish();
    assert_eq!(error.to_string(), "download failed: http status: 404");
    assert_eq!(requests.len(), 1);
    assert!(!partial.exists());
    assert!(!resume_meta_path(&partial).exists());
    assert!(!dest.exists());
}
