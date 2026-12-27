#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! Phase-2a tick-loop behaviour against the real `reims-guest-bridge`
//! server: the agent ([`Agent`]) runs over a shared [`FakePasteboard`]
//! (through a delegating wrapper, so the test can keep copying as the
//! "user" after the agent takes ownership) on an ephemeral loopback
//! bridge port, and every scenario pins the observable contract —
//! tick order, markers, state files, counters, overlay channel, and
//! the network report.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reims_core::contracts::{ClipboardDirection, ClipboardPolicy};
use reims_guest_agent::{
    Agent, AgentConfig, FakePasteboard, MountBackend, Pasteboard, PasteboardError,
    PasteboardSnapshot, Probe, SAMPLE_PNG_1X1, SnapshotFlavor, TickOutcome, file_checksum_bytes,
};
use reims_guest_bridge::{BridgeConfig, BridgeError, serve_on};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Delegating pasteboard so a test keeps a handle to the fake after
/// the agent takes ownership of the trait object.
struct SharedPasteboard(Arc<FakePasteboard>);

impl Pasteboard for SharedPasteboard {
    fn backend_name(&self) -> &'static str {
        self.0.backend_name()
    }

    fn probe(&self) -> Result<Probe, PasteboardError> {
        self.0.probe()
    }

    fn types(&self) -> Result<Vec<String>, PasteboardError> {
        self.0.types()
    }

    fn text(&self) -> Result<Option<String>, PasteboardError> {
        self.0.text()
    }

    fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
        self.0.write_text(text, stealth)
    }

    fn write_files(&self, paths: &[PathBuf]) -> Result<(), PasteboardError> {
        self.0.write_files(paths)
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_png()
    }

    fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_tiff()
    }

    fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
        self.0.write_image_png(png)
    }

    fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
        self.0.snapshot_flavors()
    }

    fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
        self.0.restore_flavors(flavors)
    }

    fn visit_flavors(
        &self,
        visit: &mut dyn FnMut(usize, &str, &[u8]) -> bool,
    ) -> Result<usize, PasteboardError> {
        self.0.visit_flavors(visit)
    }

    fn restore_flavors_from(
        &self,
        next: &mut dyn FnMut() -> Option<SnapshotFlavor>,
    ) -> Result<(), PasteboardError> {
        self.0.restore_flavors_from(next)
    }

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        self.0.frontmost_bundle_id()
    }

    fn finder_frontmost_folder(&self) -> Result<Option<PathBuf>, PasteboardError> {
        self.0.finder_frontmost_folder()
    }
}

/// A pasteboard with no desktop session behind it: probing and writing
/// files both refuse, while every other operation still reaches the
/// inner fake (the share fallback is keyed on exactly that shape).
struct UnusablePasteboard(Arc<FakePasteboard>);

impl Pasteboard for UnusablePasteboard {
    fn backend_name(&self) -> &'static str {
        self.0.backend_name()
    }

    fn probe(&self) -> Result<Probe, PasteboardError> {
        Err(PasteboardError::WriteRefused(String::from(
            "simulated probe failure",
        )))
    }

    fn types(&self) -> Result<Vec<String>, PasteboardError> {
        self.0.types()
    }

    fn text(&self) -> Result<Option<String>, PasteboardError> {
        self.0.text()
    }

    fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
        self.0.write_text(text, stealth)
    }

    fn write_files(&self, _paths: &[PathBuf]) -> Result<(), PasteboardError> {
        Err(PasteboardError::WriteRefused(String::from(
            "simulated files write failure",
        )))
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_png()
    }

    fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_tiff()
    }

    fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
        self.0.write_image_png(png)
    }

    fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
        self.0.snapshot_flavors()
    }

    fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
        self.0.restore_flavors(flavors)
    }

    fn visit_flavors(
        &self,
        visit: &mut dyn FnMut(usize, &str, &[u8]) -> bool,
    ) -> Result<usize, PasteboardError> {
        self.0.visit_flavors(visit)
    }

    fn restore_flavors_from(
        &self,
        next: &mut dyn FnMut() -> Option<SnapshotFlavor>,
    ) -> Result<(), PasteboardError> {
        self.0.restore_flavors_from(next)
    }

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        self.0.frontmost_bundle_id()
    }

    fn finder_frontmost_folder(&self) -> Result<Option<PathBuf>, PasteboardError> {
        self.0.finder_frontmost_folder()
    }
}

/// A pasteboard whose writes LAND and then report failure — the
/// timeout-after-write shape (shell rc 124 after the write already
/// happened): only the probe-verify may count it applied.
struct LandedThenFailPasteboard(Arc<FakePasteboard>);

impl Pasteboard for LandedThenFailPasteboard {
    fn backend_name(&self) -> &'static str {
        self.0.backend_name()
    }

    fn probe(&self) -> Result<Probe, PasteboardError> {
        self.0.probe()
    }

    fn types(&self) -> Result<Vec<String>, PasteboardError> {
        self.0.types()
    }

    fn text(&self) -> Result<Option<String>, PasteboardError> {
        self.0.text()
    }

    fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
        self.0.write_text(text, stealth)
    }

    fn write_files(&self, paths: &[PathBuf]) -> Result<(), PasteboardError> {
        self.0.write_files(paths)?;
        Err(PasteboardError::WriteRefused(String::from(
            "simulated timeout after write",
        )))
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_png()
    }

    fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_tiff()
    }

    fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
        self.0.write_image_png(png)?;
        Err(PasteboardError::WriteRefused(String::from(
            "simulated timeout after write",
        )))
    }

    fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
        self.0.snapshot_flavors()
    }

    fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
        self.0.restore_flavors(flavors)
    }

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        self.0.frontmost_bundle_id()
    }
}

/// A pasteboard whose file write lands DIFFERENT paths and then
/// fails: the timeout probe's exact path-set compare must refuse
/// to count it applied.
struct WrongFilesPasteboard(Arc<FakePasteboard>);

impl Pasteboard for WrongFilesPasteboard {
    fn backend_name(&self) -> &'static str {
        self.0.backend_name()
    }

    fn probe(&self) -> Result<Probe, PasteboardError> {
        self.0.probe()
    }

    fn types(&self) -> Result<Vec<String>, PasteboardError> {
        self.0.types()
    }

    fn text(&self) -> Result<Option<String>, PasteboardError> {
        self.0.text()
    }

    fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
        self.0.write_text(text, stealth)
    }

    fn write_files(&self, _paths: &[PathBuf]) -> Result<(), PasteboardError> {
        self.0
            .write_files(&[PathBuf::from("/elsewhere/not-the-download.txt")])?;
        Err(PasteboardError::WriteRefused(String::from(
            "simulated timeout after a foreign copy",
        )))
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_png()
    }

    fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.0.image_tiff()
    }

    fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
        self.0.write_image_png(png)
    }

    fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
        self.0.snapshot_flavors()
    }

    fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
        self.0.restore_flavors(flavors)
    }

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        self.0.frontmost_bundle_id()
    }
}

/// A pasteboard whose text writes fail while `fail` is set and land
/// normally otherwise: pins the failed-write retry path for host text.
struct FailingTextWritePasteboard {
    inner: Arc<FakePasteboard>,
    fail: Arc<std::sync::atomic::AtomicBool>,
}

impl Pasteboard for FailingTextWritePasteboard {
    fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }

    fn probe(&self) -> Result<Probe, PasteboardError> {
        self.inner.probe()
    }

    fn types(&self) -> Result<Vec<String>, PasteboardError> {
        self.inner.types()
    }

    fn text(&self) -> Result<Option<String>, PasteboardError> {
        self.inner.text()
    }

    fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(PasteboardError::WriteRefused(String::from(
                "simulated write failure",
            )));
        }
        self.inner.write_text(text, stealth)
    }

    fn write_files(&self, paths: &[PathBuf]) -> Result<(), PasteboardError> {
        self.inner.write_files(paths)
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.inner.image_png()
    }

    fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        self.inner.image_tiff()
    }

    fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
        self.inner.write_image_png(png)
    }

    fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
        self.inner.snapshot_flavors()
    }

    fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
        self.inner.restore_flavors(flavors)
    }

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        self.inner.frontmost_bundle_id()
    }
}

/// A mount backend that never mounts anything: the phase-2d mount
/// tick cadence runs on tick 1 of these clipboard scenarios, and
/// it must stay inert (no real `mount`/`mount_webdav` subprocess)
/// while the roots layout still materializes.
struct NoMountBackend;

impl MountBackend for NoMountBackend {
    fn listing(&self) -> String {
        String::new()
    }

    fn probe_live(&self, _node: &Path) -> bool {
        false
    }

    fn mount_webdav(&self, _root_id: &str, _node: &Path) -> bool {
        false
    }

    fn unmount_force(&self, _node: &Path) {}
}

fn no_mounts() -> Arc<dyn MountBackend> {
    Arc::new(NoMountBackend)
}

struct Fixture {
    _root: tempfile::TempDir,
    address: SocketAddr,
    state_dir: PathBuf,
    policy_handle: std::sync::Arc<std::sync::RwLock<ClipboardPolicy>>,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fixture_with_policy(policy: Option<ClipboardPolicy>) -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let share = root.path().join("share");
    let state_dir = root.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("state dir");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let mut config = BridgeConfig::new(0, "secret", share);
    if let Some(policy) = policy {
        config = config.with_clipboard_policy(policy);
    }
    let policy_handle = config.clipboard_policy_handle();
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _root: root,
        address,
        state_dir,
        policy_handle,
        server,
    }
}

async fn fixture() -> Fixture {
    fixture_with_policy(None).await
}

/// Builds an agent on a zero-wait longpoll (the shell tick's 1 s wait
/// is pinned separately by the empty-slot test).
fn agent(fixture: &Fixture, fake: &Arc<FakePasteboard>) -> Agent {
    agent_with(fixture, fake, 0, None)
}

fn agent_with(
    fixture: &Fixture,
    fake: &Arc<FakePasteboard>,
    wait_secs: u64,
    max_bytes: Option<usize>,
) -> Agent {
    let mut config = AgentConfig::loopback(fixture.address, "secret", fixture.state_dir.clone())
        .with_longpoll_wait_secs(wait_secs);
    if let Some(max) = max_bytes {
        config = config.with_max_bytes(max);
    }
    Agent::new(config, Box::new(SharedPasteboard(Arc::clone(fake)))).with_mount_backend(no_mounts())
}

/// Builds an agent on `fixture`'s bridge with an arbitrary boxed
/// pasteboard (the timeout-after-write wrappers above).
fn agent_boxed(fixture: &Fixture, pasteboard: Box<dyn Pasteboard>) -> Agent {
    let config = AgentConfig::loopback(fixture.address, "secret", fixture.state_dir.clone())
        .with_longpoll_wait_secs(0);
    Agent::new(config, pasteboard).with_mount_backend(no_mounts())
}

/// Builds an agent on a proxy address (the mismatch/cancel tests).
fn agent_via(fixture: &Fixture, fake: &Arc<FakePasteboard>, address: SocketAddr) -> Agent {
    let config = AgentConfig::loopback(address, "secret", fixture.state_dir.clone())
        .with_longpoll_wait_secs(0);
    Agent::new(config, Box::new(SharedPasteboard(Arc::clone(fake)))).with_mount_backend(no_mounts())
}

/// The fixture root: the agent's derived home dir (the state dir
/// is `<root>/state`), where `ReimsClipboard-<id>` staging dirs and
/// the guest scratch files live.
fn fixture_home(fixture: &Fixture) -> PathBuf {
    fixture
        .state_dir
        .parent()
        .expect("state dir has a parent")
        .to_path_buf()
}

/// Retunes the running bridge's clipboard policy live.
fn set_policy(fixture: &Fixture, policy: ClipboardPolicy) {
    *fixture
        .policy_handle
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
}

fn current_policy(fixture: &Fixture) -> ClipboardPolicy {
    *fixture
        .policy_handle
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn epoch_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn http_request(method: &str, path: &str, body: &[u8], extra_headers: &str) -> Vec<u8> {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n{extra_headers}\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

async fn raw_request(address: SocketAddr, raw: &[u8]) -> Vec<u8> {
    let mut stream = reims_testkit::connect_with_retry(address)
        .await
        .expect("connect");
    stream.write_all(raw).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    response
}

fn status_of(response: &[u8]) -> u16 {
    let text = String::from_utf8_lossy(response);
    text.split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status line")
}

fn body_of(response: &[u8]) -> &[u8] {
    response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(response, |position| &response[position + 4..])
}

async fn bridge_text(fixture: &Fixture) -> String {
    let response = raw_request(fixture.address, &http_request("GET", "/clipboard", b"", "")).await;
    assert_eq!(status_of(&response), 200, "bridge text read refused");
    String::from_utf8_lossy(body_of(&response)).into_owned()
}

async fn bridge_stats(fixture: &Fixture) -> serde_json::Value {
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard/stats", b"", ""),
    )
    .await;
    assert_eq!(status_of(&response), 200, "stats read refused");
    serde_json::from_slice(body_of(&response)).expect("stats parse")
}

async fn bridge_meta(fixture: &Fixture) -> reims_guest_agent::ClipboardMetaWire {
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b"", ""),
    )
    .await;
    assert_eq!(status_of(&response), 200, "meta read refused");
    serde_json::from_slice(body_of(&response)).expect("meta parse")
}

async fn bridge_file_bytes(fixture: &Fixture, id: u64, name: &str) -> Vec<u8> {
    let path = format!(
        "/clipboard/bytes/{id}/{}",
        reims_guest_agent::percent_encode_segment(name)
    );
    let response = raw_request(fixture.address, &http_request("GET", &path, b"", "")).await;
    assert_eq!(status_of(&response), 200, "clipboard bytes read refused");
    body_of(&response).to_vec()
}

/// Host-side typed text post, as the launcher sends it.
async fn host_post_text(fixture: &Fixture, text: &str) {
    let body = serde_json::json!({"kind": "text", "text": text}).to_string();
    let response = raw_request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard.json",
            body.as_bytes(),
            "X-Reims-Clip-Origin: host\r\n",
        ),
    )
    .await;
    assert_eq!(status_of(&response), 204, "host text post refused");
}

/// Host-side typed files post, as the launcher sends it.
async fn host_post_files(fixture: &Fixture, entries: &[(&str, &[u8])]) {
    host_post_files_with_method(fixture, entries, None).await;
}

/// [`host_post_files`] with the poster-named transfer method field
/// (`Some("drag")` for a host drop, `Some("copy")` for a capture).
async fn host_post_files_with_method(
    fixture: &Fixture,
    entries: &[(&str, &[u8])],
    method: Option<&str>,
) {
    let files: Vec<_> = entries
        .iter()
        .map(|(name, bytes)| {
            serde_json::json!({
                "name": name,
                "data_base64": reims_guest_bridge::base64_encode(bytes),
            })
        })
        .collect();
    let mut payload = serde_json::json!({"kind": "files", "files": files});
    if let Some(method) = method {
        payload["method"] = serde_json::Value::String(method.to_owned());
    }
    let body = payload.to_string();
    let response = raw_request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard.json",
            body.as_bytes(),
            "X-Reims-Clip-Origin: host\r\n",
        ),
    )
    .await;
    assert_eq!(status_of(&response), 204, "host files post refused");
}

/// Host-side typed image post, as the launcher sends it.
async fn host_post_image(fixture: &Fixture, png: &[u8]) {
    let body = serde_json::json!({
        "kind": "image",
        "png_base64": reims_guest_bridge::base64_encode(png),
    })
    .to_string();
    let response = raw_request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard.json",
            body.as_bytes(),
            "X-Reims-Clip-Origin: host\r\n",
        ),
    )
    .await;
    assert_eq!(status_of(&response), 204, "host image post refused");
}

/// How the test proxy mangles `GET /clipboard/bytes/...` answers
/// (every other route relays the real bridge untouched): the real
/// bridge serves meta-consistent sizes, so a size mismatch and a
/// slow-enough-to-cancel download can only be produced in flight.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProxyMode {
    /// Forward the headers but only half the body, then close.
    TruncateBytes,
    /// Forward the headers, then dribble the body in small chunks
    /// with pauses — and drop the overlay cancel token into the
    /// agent's state dir part-way through, like the real panel
    /// button would.
    DribbleBytes,
    /// Accept the first portal upload, read its whole body, then
    /// close without answering — the ephemeral connect/stall
    /// shape a live upload can hit; later uploads relay normally.
    DropFirstUpload,
    /// Answer the first legacy text post (`POST /clipboard`) with a
    /// `409 stale clipboard post`; later requests relay normally.
    RejectFirstLegacyTextPost,
}

struct Proxy {
    address: SocketAddr,
    bytes_requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn proxy_read_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut raw: Vec<u8> = Vec::new();
    let mut buffer = [0_u8; 8192];
    let header_end = loop {
        let count = stream.read(&mut buffer).await.ok()?;
        if count == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..count]);
        if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let header = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut content_length: usize = 0;
    for line in header.lines() {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    while raw.len() < header_end + content_length {
        let count = stream.read(&mut buffer).await.ok()?;
        if count == 0 {
            break;
        }
        raw.extend_from_slice(&buffer[..count]);
    }
    Some(raw)
}

async fn spawn_proxy(real: SocketAddr, mode: ProxyMode, state_dir: PathBuf) -> Proxy {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("proxy bind");
    let bytes_requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&bytes_requests);
    let upload_dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let legacy_text_rejected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let accept_task = tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let counter = Arc::clone(&counter);
            let upload_dropped = Arc::clone(&upload_dropped);
            let legacy_text_rejected = Arc::clone(&legacy_text_rejected);
            let action_file = state_dir.join("overlay-action.txt");
            tokio::spawn(async move {
                let Some(request) = proxy_read_request(&mut client).await else {
                    return;
                };
                let text = String::from_utf8_lossy(&request).into_owned();
                let first_line = text.lines().next().unwrap_or_default();
                let method = first_line.split_whitespace().next().unwrap_or_default();
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let is_bytes = path.starts_with("/clipboard/bytes/");
                if is_bytes {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
                if mode == ProxyMode::DropFirstUpload
                    && path.starts_with("/files/")
                    && !upload_dropped.swap(true, Ordering::SeqCst)
                {
                    let _ = client.shutdown().await;
                    return;
                }
                if mode == ProxyMode::RejectFirstLegacyTextPost
                    && method == "POST"
                    && path == "/clipboard"
                    && !legacy_text_rejected.swap(true, Ordering::SeqCst)
                {
                    let body = r#"{"error":"stale clipboard post"}"#;
                    let response = format!(
                        "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = client.write_all(response.as_bytes()).await;
                    let _ = client.shutdown().await;
                    return;
                }
                let Ok(mut upstream) = reims_testkit::connect_with_retry(real).await else {
                    return;
                };
                if upstream.write_all(&request).await.is_err() {
                    return;
                }
                let mut response: Vec<u8> = Vec::new();
                if upstream.read_to_end(&mut response).await.is_err() {
                    return;
                }
                let Some(sep) = response.windows(4).position(|w| w == b"\r\n\r\n") else {
                    let _ = client.write_all(&response).await;
                    return;
                };
                let head_end = sep + 4;
                if !is_bytes {
                    let _ = client.write_all(&response).await;
                    return;
                }
                match mode {
                    ProxyMode::DropFirstUpload | ProxyMode::RejectFirstLegacyTextPost => {
                        let _ = client.write_all(&response).await;
                    }
                    ProxyMode::TruncateBytes => {
                        let half = head_end + (response.len() - head_end) / 2;
                        let _ = client.write_all(&response[..half]).await;
                        let _ = client.flush().await;
                        let _ = client.shutdown().await;
                    }
                    ProxyMode::DribbleBytes => {
                        if client.write_all(&response[..head_end]).await.is_err() {
                            return;
                        }
                        let _ = client.flush().await;
                        let mut wrote_cancel = false;
                        for (index, chunk) in response[head_end..].chunks(128).enumerate() {
                            if client.write_all(chunk).await.is_err() {
                                break;
                            }
                            let _ = client.flush().await;
                            if index == 7 && !wrote_cancel {
                                let _ = std::fs::write(&action_file, "cancel");
                                wrote_cancel = true;
                            }
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    }
                }
            });
        }
    });
    Proxy {
        address,
        bytes_requests,
        accept_task,
    }
}

fn event_lines(state_dir: &Path) -> Vec<serde_json::Value> {
    let text =
        std::fs::read_to_string(state_dir.join("overlay-events.jsonl")).expect("events ring");
    text.lines()
        .map(|line| serde_json::from_str(line).expect("event parses"))
        .collect()
}

#[tokio::test]
async fn tick_detects_guest_files_before_host_text_apply_and_acks_typed_text() {
    let fixture = fixture().await;
    host_post_text(&fixture, "host text").await;

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    // The user's file copy lands after startup (so it is not the
    // seeded marker) and before the tick's host apply can overwrite
    // the pasteboard. The copied paths sit under an echo-staged
    // `ReimsClipboard-*` dir: with phase 2b's guest upload live, a
    // real user copy would be uploaded first and replace the
    // bridge's host text payload (the shell behaviour too), which
    // is not what this ordering pin is about.
    let staged = fixture_home(&fixture).join("ReimsClipboard-7");
    let one = staged.join("one.txt");
    let two = staged.join("two.txt");
    fake.user_copy_files_filenames(&[
        one.to_string_lossy().into_owned(),
        two.to_string_lossy().into_owned(),
    ]);

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert!(outcome.clipboard_block_ok);
    // Detection ran BEFORE the host apply overwrote the pasteboard:
    // the flag is this tick's even though the pasteboard now holds
    // text and no longer carries any files.
    assert!(outcome.clip_has_files, "detection must precede the apply");
    assert!(fake.probe().expect("probe").file_paths().is_empty());
    assert!(outcome.legacy_host_applied);
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("host text"),
        "host text applied over the file copy"
    );
    // Typed text recorded the payload id.
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id file"),
        "1"
    );
    assert_eq!(agent.last_text(), "host text");
    assert_eq!(agent.seen_text(), "host text");

    let events = event_lines(&fixture.state_dir);
    assert_eq!(events.len(), 1, "exactly one h2g text event: {events:?}");
    assert_eq!(events[0]["dir"], "h2g");
    assert_eq!(events[0]["kind"], "text");
    assert_eq!(events[0]["bytes"], 9);
    assert_eq!(events[0]["result"], "ok");
    assert_eq!(events[0]["stage"], "done");
}

#[tokio::test]
async fn guest_text_uploads_once_in_cyrillic_and_is_not_resent() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_text("привет, гость");

    let outcome = agent.tick().await;
    assert!(outcome.legacy_guest_uploaded);
    assert!(!outcome.legacy_host_applied);
    assert_eq!(bridge_text(&fixture).await, "привет, гость");
    assert_eq!(agent.last_text(), "привет, гость");
    assert_eq!(agent.seen_text(), "привет, гость");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 1);

    // The same text is the synced marker now: neither the legacy
    // path nor the 200-echo typed branch uploads it again.
    let outcome = agent.tick().await;
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 1);
    assert_eq!(bridge_text(&fixture).await, "привет, гость");
}

/// A fresh guest copy wins over an older host text sitting in the bridge
/// slot: the host apply used to run before the upload in the same tick and
/// overwrite (lose) the user's copy. The copy is uploaded instead.
#[tokio::test]
async fn a_fresh_guest_copy_wins_over_an_older_host_text_apply() {
    let fixture = fixture().await;
    host_post_text(&fixture, "host old").await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_text("guest new");

    let outcome = agent.tick().await;
    assert!(outcome.clipboard_block_ok);
    assert!(
        outcome.legacy_guest_uploaded,
        "the fresh guest copy is uploaded"
    );
    assert!(
        !outcome.legacy_host_applied,
        "the older host text is not applied over the fresh copy"
    );
    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("guest new"),
        "the guest copy survives the tick"
    );
    assert_eq!(bridge_text(&fixture).await, "guest new");
    assert_eq!(agent.last_text(), "guest new");
}

/// A host text equal to the last synced marker must still be applied when
/// the actual pasteboard drifted away (guest copy that could not upload):
/// the marker is confirmed echo state, never proof of the pasteboard.
#[tokio::test]
async fn host_text_reapplies_when_actual_pasteboard_drifted_from_last_marker() {
    let fixture = fixture().await;
    host_post_text(&fixture, "same host").await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let first = agent.tick().await;
    assert!(first.legacy_host_applied);
    assert_eq!(fake.text().expect("text").as_deref(), Some("same host"));
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.last_text(), "same host");

    // Guest-to-host forbidden: the guest copy stays local and unsynced.
    let mut policy = current_policy(&fixture);
    policy.direction = ClipboardDirection::HostToGuest;
    set_policy(&fixture, policy);
    let adopted = agent.tick().await;
    assert!(adopted.clipboard_block_ok, "policy refreshed on the 304");

    fake.user_copy_text("guest drift");
    host_post_text(&fixture, "same host").await;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert!(
        outcome.legacy_host_applied,
        "the pasteboard holds guest drift, not the host text"
    );
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(fake.text().expect("text").as_deref(), Some("same host"));
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "2"
    );
    assert_eq!(agent.last_text(), "same host");
    assert_eq!(agent.seen_text(), "same host");
    let events = event_lines(&fixture.state_dir);
    let h2g = events.iter().filter(|event| event["dir"] == "h2g").count();
    let g2h = events.iter().filter(|event| event["dir"] == "g2h").count();
    assert_eq!(h2g, 2, "both host applies journaled: {events:?}");
    assert_eq!(g2h, 0, "no guest upload/echo event: {events:?}");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);

    // Normal echo suppression still holds: the applied host text is the
    // local pasteboard and the confirmed last marker, so nothing loops.
    let cc = fake.probe().expect("probe").change_count;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");
    assert!(!outcome.legacy_host_applied);
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(fake.probe().expect("probe").change_count, cc);
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);
}

/// A fresh guest copy whose POST fails (409/network) is not overwritten by
/// an older host slot in the same tick: the upload retries next tick and
/// the pasteboard keeps the guest text.
#[tokio::test]
async fn failed_fresh_guest_upload_keeps_copy_and_blocks_host_apply() {
    let fixture = fixture().await;
    host_post_text(&fixture, "older host").await;
    let proxy = spawn_proxy(
        fixture.address,
        ProxyMode::RejectFirstLegacyTextPost,
        fixture.state_dir.clone(),
    )
    .await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_via(&fixture, &fake, proxy.address);
    fake.user_copy_text("fresh guest");

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert!(outcome.clipboard_block_ok);
    assert!(!outcome.legacy_guest_uploaded);
    assert!(
        !outcome.legacy_host_applied,
        "a failed fresh upload must not let the host slot overwrite it"
    );
    assert_eq!(fake.text().expect("text").as_deref(), Some("fresh guest"));
    assert_eq!(bridge_text(&fixture).await, "older host");
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "typed apply was skipped too"
    );
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);

    // Next tick retries the upload: it succeeds and the guest copy stays.
    let outcome = agent.tick().await;
    assert!(outcome.legacy_guest_uploaded);
    assert!(!outcome.legacy_host_applied);
    assert_eq!(fake.text().expect("text").as_deref(), Some("fresh guest"));
    assert_eq!(bridge_text(&fixture).await, "fresh guest");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 1);
}

/// A failed host text write records no applied id and advances no marker;
/// the retained longpoll snapshot retries the write on the next tick.
#[tokio::test]
async fn failed_host_text_write_keeps_id_for_next_tick_retry() {
    let fixture = fixture().await;
    host_post_text(&fixture, "retry host").await;
    let fake = Arc::new(FakePasteboard::new());
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut agent = agent_boxed(
        &fixture,
        Box::new(FailingTextWritePasteboard {
            inner: Arc::clone(&fake),
            fail: Arc::clone(&fail),
        }),
    );

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert!(!outcome.legacy_host_applied);
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(fake.text().expect("text"), None, "pasteboard untouched");
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "a failed write must not record the applied id"
    );
    assert_eq!(agent.last_text(), "", "failed writes update no markers");

    fail.store(false, std::sync::atomic::Ordering::SeqCst);
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304", "retained snapshot retries");
    assert!(outcome.legacy_host_applied);
    assert_eq!(fake.text().expect("text").as_deref(), Some("retry host"));
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.last_text(), "retry host");
    assert_eq!(agent.seen_text(), "retry host");
}

#[tokio::test]
async fn empty_slot_waits_out_the_longpoll_and_never_acks() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    // The real 1 s tick wait: the never-set slot must answer 304
    // only after the bridge-side wait (S8c), not spin instant 200s.
    let mut agent = agent_with(&fixture, &fake, 1, None);

    let started = Instant::now();
    let outcome = agent.tick().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(800),
        "empty-slot tick returned after {elapsed:?}; the longpoll did not pace it"
    );
    assert_eq!(outcome.lp_status, "304");
    assert!(outcome.clipboard_block_ok);
    assert!(!outcome.legacy_host_applied && !outcome.legacy_guest_uploaded);
    let stats = bridge_stats(&fixture).await;
    assert_eq!(stats["g2h_text"], 0);
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "id 0 is never recorded as applied"
    );
    assert!(
        !fixture.state_dir.join("overlay-events.jsonl").exists(),
        "no clipboard events on an untouched tick"
    );
}

#[tokio::test]
async fn retained_snapshot_304_does_not_reapply() {
    let fixture = fixture().await;
    host_post_text(&fixture, "stable text").await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);

    let first = agent.tick().await;
    assert_eq!(first.lp_status, "200");
    assert_eq!(fake.text().expect("text").as_deref(), Some("stable text"));
    let cc_after_first = fake.probe().expect("probe").change_count;

    let second = agent.tick().await;
    assert_eq!(second.lp_status, "304", "snapshot retained across the 304");
    assert!(!second.legacy_host_applied);
    assert_eq!(
        fake.probe().expect("probe").change_count,
        cc_after_first,
        "the retained snapshot is deduped by host_last_id, not re-applied"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id file"),
        "1",
        "the applied payload id was recorded"
    );
}

#[tokio::test]
async fn oversize_text_is_seen_once_and_never_uploaded() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_with(&fixture, &fake, 0, Some(4));
    fake.user_copy_text("12345");

    let outcome = agent.tick().await;
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(
        agent.seen_text(),
        "12345",
        "ineligible once, remembered seen"
    );
    assert_eq!(agent.last_text(), "");
    assert_eq!(bridge_text(&fixture).await, "");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);

    let outcome = agent.tick().await;
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);
}

/// Ineligible text (here a string naming an existing file) is re-evaluated
/// every tick instead of staying permanently swallowed by `seen_text`: once
/// it becomes eligible it uploads without waiting for a new copy.
#[tokio::test]
async fn ineligible_text_uploads_once_it_becomes_eligible() {
    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-text");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let file = scratch.join("becomes-eligible.txt");
    std::fs::write(&file, b"bytes").expect("write file");
    let path_text = file.to_string_lossy().into_owned();
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_text(&path_text);

    let outcome = agent.tick().await;
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(agent.seen_text(), path_text, "ineligible text noted seen");
    assert_eq!(agent.last_text(), "");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);
    assert_eq!(bridge_text(&fixture).await, "");

    std::fs::remove_file(&file).expect("remove file");
    let outcome = agent.tick().await;
    assert!(
        outcome.legacy_guest_uploaded,
        "same text becomes eligible once the file no longer exists"
    );
    assert_eq!(bridge_text(&fixture).await, path_text);
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 1);
}

/// Text-only policy: a multi-file copy that also carries its paths as
/// plain text must not upload as text; the change gate still detects the
/// file payload once per copy and replays the flag on unchanged ticks.
#[tokio::test]
async fn multi_file_paths_never_upload_as_text_with_files_and_images_off() {
    let fixture = fixture_with_policy(Some(ClipboardPolicy {
        sync_text: true,
        sync_files: false,
        sync_images: false,
        ..ClipboardPolicy::default()
    }))
    .await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let one = fixture.state_dir.join("one.txt");
    let two = fixture.state_dir.join("two.txt");
    std::fs::write(&one, b"one").expect("write one");
    std::fs::write(&two, b"two").expect("write two");
    fake.user_copy_files_with_pbpaste_text(&[
        one.to_string_lossy().into_owned(),
        two.to_string_lossy().into_owned(),
    ]);

    let outcome = agent.tick().await;
    assert!(
        outcome.clip_has_files,
        "the file payload is detected with file/image uploads off"
    );
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(agent.seen_text(), "", "file paths are not marked seen text");
    assert_eq!(agent.last_text(), "");
    assert_eq!(bridge_text(&fixture).await, "");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);

    // Unchanged tick replays the cached detection: no second probe, no reject.
    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);
    let rejects = event_lines(&fixture.state_dir)
        .into_iter()
        .filter(|event| event["error"] == "policy-files-off")
        .count();
    assert_eq!(rejects, 1, "detected once, not re-synced every tick");

    // Legitimate text still uploads under the same text-only policy.
    fake.user_copy_text("legit text");
    let outcome = agent.tick().await;
    assert!(!outcome.clip_has_files);
    assert!(outcome.legacy_guest_uploaded);
    assert_eq!(bridge_text(&fixture).await, "legit text");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 1);
}

#[tokio::test]
async fn file_paths_never_upload_as_text() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let one = fixture.state_dir.join("one.txt");
    let two = fixture.state_dir.join("two.txt");
    std::fs::write(&one, b"one").expect("write one");
    std::fs::write(&two, b"two").expect("write two");
    // pbpaste would print both paths for this copy; joined, the
    // string is not itself an existing file, so only the
    // clip_has_files guard can keep it off the wire.
    fake.user_copy_files_with_pbpaste_text(&[
        one.to_string_lossy().into_owned(),
        two.to_string_lossy().into_owned(),
    ]);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(agent.seen_text(), "", "guard leaves both markers behind");
    assert_eq!(agent.last_text(), "");
    assert_eq!(bridge_text(&fixture).await, "");
    assert_eq!(bridge_stats(&fixture).await["g2h_text"], 0);
    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some(format!("{}\n{}", one.display(), two.display()).as_str()),
        "the pasteboard copy is untouched"
    );
}

#[tokio::test]
async fn disabled_policy_503_gates_host_blocks_and_keeps_guest_markers() {
    let fixture = fixture_with_policy(Some(ClipboardPolicy {
        enabled: false,
        ..ClipboardPolicy::default()
    }))
    .await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_text("guest secret");

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "503");
    assert!(!outcome.clipboard_block_ok);
    assert!(!agent.clip_enabled(), "503 pins the cached policy off");
    // Detection still ran (no files), the guest upload was attempted
    // and refused by the in-tick policy gate, so both markers stay
    // behind for a re-enable retry — seen_text must NOT swallow it.
    assert!(!outcome.clip_has_files);
    assert!(!outcome.legacy_guest_uploaded);
    assert_eq!(
        agent.seen_text(),
        "",
        "policy-forbidden leaves markers behind"
    );
    assert_eq!(agent.last_text(), "");
    assert_eq!(fake.text().expect("text").as_deref(), Some("guest secret"));

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("overlay-state.json"))
            .expect("overlay state"),
    )
    .expect("overlay state parses");
    assert_eq!(state["lp_status"], "503");
    assert_eq!(state["clip_enabled"], 0);
    assert_eq!(state["transfer"], serde_json::Value::Null);
}

#[tokio::test]
async fn overlay_state_and_network_report_keep_the_shell_formats() {
    let fixture = fixture().await;
    // Pre-seeded counter history in the shell formats: per-source
    // files from two writers.
    std::fs::write(
        fixture.state_dir.join("typed_image_applied.count.main"),
        "3",
    )
    .expect("seed main counter");
    std::fs::write(fixture.state_dir.join("guest_files_failed.count.sync"), "4")
        .expect("seed sync counter");
    std::fs::write(fixture.state_dir.join("input-last-error"), "decode-failed")
        .expect("seed input error");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");

    let raw = std::fs::read_to_string(fixture.state_dir.join("overlay-state.json"))
        .expect("overlay state");
    let state: serde_json::Value = serde_json::from_str(&raw).expect("state parses");
    assert_eq!(state["v"], 1);
    assert_eq!(state["agent_pid"], std::process::id());
    assert_eq!(state["lp_status"], "304");
    assert_eq!(state["clip_enabled"], 1);
    assert_eq!(state["clip_direction"], "bidirectional");
    assert_eq!(state["clip_text"], 1);
    assert_eq!(state["clip_files"], 1);
    assert_eq!(state["clip_images"], 1);
    assert_eq!(state["share_mounted"], 0);
    assert_eq!(state["last_error"], "");
    assert_eq!(state["counters"]["typed_image_applied"], 3);
    assert_eq!(state["counters"]["guest_files_failed"], 4);
    assert_eq!(state["counters"]["guest_files_uploaded"], 0);
    assert_eq!(state["transfer"], serde_json::Value::Null);
    assert_eq!(state["events"], serde_json::json!([]));
    let conf = std::fs::read_to_string(fixture.state_dir.join("overlay.conf"))
        .expect("overlay.conf created on the tick-1 cadence");
    assert!(conf.contains("position=top-right\n"), "{conf}");

    // The tick-1 report is posted detached; poll the bridge copy.
    let mut report = String::new();
    for _ in 0..60 {
        let response =
            raw_request(fixture.address, &http_request("GET", "/network", b"", "")).await;
        report = String::from_utf8_lossy(body_of(&response)).into_owned();
        if report.contains("agent_impl=rust") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(report.contains("agent_impl=rust\n"), "report: {report}");
    assert!(
        report.contains(&format!("agent_version={}\n", env!("CARGO_PKG_VERSION"))),
        "report: {report}"
    );
    assert!(
        report.contains("typed_image_applied=3\n"),
        "report: {report}"
    );
    assert!(
        report.contains("guest_files_failed=4\n"),
        "report: {report}"
    );
    assert!(
        report.contains("input_last_error=decode-failed\n"),
        "report: {report}"
    );
}

#[tokio::test]
async fn h2g_files_unicode_names_apply_size_verified_and_ack() {
    let fixture = fixture().await;
    host_post_files(
        &fixture,
        &[
            ("отчёт (1).pdf", b"unicode-bytes"),
            ("plain.txt", b"second"),
        ],
    )
    .await;

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert!(outcome.clipboard_block_ok);

    let home = fixture_home(&fixture);
    let first = home.join("ReimsClipboard-1").join("отчёт (1).pdf");
    let second = home.join("ReimsClipboard-1").join("plain.txt");
    assert_eq!(std::fs::read(&first).expect("first file"), b"unicode-bytes");
    assert_eq!(std::fs::read(&second).expect("second file"), b"second");
    let probe = fake.probe().expect("probe");
    assert_eq!(
        probe.file_paths(),
        [
            first.to_string_lossy().as_ref(),
            second.to_string_lossy().as_ref()
        ],
        "pasteboard published the staged paths (NSURL source)"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
    assert_eq!(agent.counter_sum("typed_files_failed"), 0);
    assert!(
        !fixture.state_dir.join("clipboard-host-retry").exists(),
        "success clears the retry gate record"
    );

    let events = event_lines(&fixture.state_dir);
    let stages: Vec<&str> = events
        .iter()
        .filter(|event| event["dir"] == "h2g" && event["kind"] == "files")
        .map(|event| event["stage"].as_str().expect("stage"))
        .collect();
    assert_eq!(stages, ["started", "progress", "progress", "done"]);
    assert_eq!(events[0]["name"], "отчёт (1).pdf");
    assert_eq!(events[0]["bytes"], 19, "started carries the total size");
    assert_eq!(events[3]["result"], "ok");

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("overlay-state.json"))
            .expect("overlay state"),
    )
    .expect("overlay state parses");
    assert_eq!(
        state["transfer"],
        serde_json::Value::Null,
        "idle after tick"
    );
    assert_eq!(state["counters"]["typed_files_applied"], 1);

    // Retained snapshot on the next 304 tick dedupes by host_last_id.
    let cc = fake.probe().expect("probe").change_count;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");
    assert_eq!(fake.probe().expect("probe").change_count, cc);
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
}

/// The poster-named method rides the whole typed apply: a host-drop
/// payload journals `drag` on every stage (with the PNG dimensions
/// of a dropped image file), a clipboard capture journals `copy`,
/// and a payload with no method journals the empty method.
#[tokio::test]
async fn h2g_files_journal_the_poster_method_drag_copy_and_absent() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);

    host_post_files_with_method(
        &fixture,
        &[
            ("shot.png", SAMPLE_PNG_1X1.as_slice()),
            ("notes.txt", b"second"),
        ],
        Some("drag"),
    )
    .await;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    let events = event_lines(&fixture.state_dir);
    let files_events: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["dir"] == "h2g" && event["kind"] == "files")
        .collect();
    assert_eq!(files_events.len(), 4, "started/progress x2/done");
    for event in &files_events {
        assert_eq!(event["method"], "drag", "every stage: {event}");
    }
    // The PNG file's progress row and the batch terminal (whose name
    // is the first file) carry its dimensions; the txt row does not.
    assert_eq!(files_events[1]["name"], "shot.png");
    assert_eq!(files_events[1]["dim"], "1x1");
    assert_eq!(files_events[2]["dim"], "");
    assert_eq!(files_events[3]["dim"], "1x1");

    // A clipboard capture payload right after journals `copy`.
    host_post_files_with_method(&fixture, &[("copied.txt", b"third")], Some("copy")).await;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    let events = event_lines(&fixture.state_dir);
    let copied: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["name"] == "copied.txt")
        .collect();
    assert!(!copied.is_empty(), "the copy payload journaled");
    for event in &copied {
        assert_eq!(event["method"], "copy", "every stage: {event}");
    }

    // And a method-less payload (older studio) journals empty.
    host_post_files(&fixture, &[("legacy.txt", b"fourth")]).await;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    let events = event_lines(&fixture.state_dir);
    let legacy: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["name"] == "legacy.txt")
        .collect();
    assert!(!legacy.is_empty(), "the legacy payload journaled");
    for event in &legacy {
        assert_eq!(event["method"], "", "no chip for older posters: {event}");
    }
}

#[tokio::test]
async fn h2g_files_size_mismatch_never_writes_or_acks_and_backs_off() {
    let fixture = fixture().await;
    let payload = vec![7_u8; 2048];
    host_post_files(&fixture, &[("отчёт mismatch.bin", &payload)]).await;
    let proxy = spawn_proxy(
        fixture.address,
        ProxyMode::TruncateBytes,
        fixture.state_dir.clone(),
    )
    .await;

    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("keep me");
    let mut agent = agent_via(&fixture, &fake, proxy.address);
    let cc_before = fake.probe().expect("probe").change_count;

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        fake.probe().expect("probe").change_count,
        cc_before,
        "size mismatch must not touch the pasteboard"
    );
    assert_eq!(fake.text().expect("text").as_deref(), Some("keep me"));
    assert!(fake.probe().expect("probe").file_paths().is_empty());
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "host_last_id not recorded"
    );
    assert_eq!(agent.counter_sum("typed_files_failed"), 1);
    assert_eq!(agent.counter_sum("typed_files_applied"), 0);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("typed_files_failed-failed-id"))
            .expect("failed id file"),
        "1"
    );
    let staged = fixture_home(&fixture)
        .join("ReimsClipboard-1")
        .join("отчёт mismatch.bin");
    assert!(!staged.exists(), "truncated body never renamed into place");
    let mut part_os = staged.as_os_str().to_owned();
    part_os.push(".part");
    assert!(!PathBuf::from(part_os).exists(), ".part removed");

    let events = event_lines(&fixture.state_dir);
    let last = events.last().expect("failure event");
    assert_eq!(last["dir"], "h2g");
    assert_eq!(last["kind"], "files");
    assert_eq!(last["result"], "failed");
    assert_eq!(last["error"], "download-failed");
    assert_eq!(last["stage"], "done");
    assert_eq!(
        proxy
            .bytes_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "exactly one download attempt"
    );

    // The retry gate recorded at the attempt backs the next tick
    // off: no second download, no counter inflation.
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");
    assert_eq!(
        proxy
            .bytes_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "60 s retry gate must not hammer the bridge"
    );
    assert_eq!(agent.counter_sum("typed_files_failed"), 1);
}

#[tokio::test]
async fn h2g_files_preseeded_retry_marker_gates_until_deadline_passes() {
    let fixture = fixture().await;
    host_post_files(&fixture, &[("retry.bin", b"retry-bytes")]).await;

    // Seed the retry record directly (time manipulation through the
    // state file): id 1 backed off for an hour.
    let future = epoch_now() + 3600;
    std::fs::write(
        fixture.state_dir.join("clipboard-host-retry"),
        format!("1 {future}\n"),
    )
    .expect("seed retry marker");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert!(
        fake.probe().expect("probe").file_paths().is_empty(),
        "backed-off apply must not download or write"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 0);
    assert_eq!(agent.counter_sum("typed_files_failed"), 0);
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "a backed-off apply records no applied id"
    );

    // Move the deadline into the past in the state file: the next
    // tick may attempt, succeeds, and clears the record.
    std::fs::write(fixture.state_dir.join("clipboard-host-retry"), "1 1\n")
        .expect("expire retry marker");
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304", "retained snapshot retries");
    let staged = fixture_home(&fixture)
        .join("ReimsClipboard-1")
        .join("retry.bin");
    assert_eq!(std::fs::read(&staged).expect("staged file"), b"retry-bytes");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().as_ref()]
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
    assert!(
        !fixture.state_dir.join("clipboard-host-retry").exists(),
        "success cleared the expired record (gate re-recorded then cleared)"
    );
}

#[tokio::test]
async fn h2g_image_round_trip_seeds_echo_hash_and_never_reuploads() {
    let fixture = fixture().await;
    host_post_image(&fixture, &SAMPLE_PNG_1X1).await;

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        fake.image_png().expect("image").as_deref(),
        Some(SAMPLE_PNG_1X1.as_slice())
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.counter_sum("typed_image_applied"), 1);
    assert_eq!(agent.counter_sum("typed_image_failed"), 0);
    // Echo-hash seed: the applied PNG's file_checksum.
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-guest-image.hash"))
            .expect("image hash seed"),
        file_checksum_bytes(&SAMPLE_PNG_1X1)
    );
    assert_eq!(
        std::fs::read(fixture.state_dir.join("clipboard-host.png")).expect("host png temp"),
        SAMPLE_PNG_1X1.as_slice()
    );

    let events = event_lines(&fixture.state_dir);
    let stages: Vec<&str> = events
        .iter()
        .filter(|event| event["dir"] == "h2g" && event["kind"] == "image")
        .map(|event| event["stage"].as_str().expect("stage"))
        .collect();
    assert_eq!(stages, ["started", "progress", "done"]);

    // Next tick: detection captures the same image, the seeded hash
    // suppresses the guest upload, and the retained snapshot dedupes.
    let cc = fake.probe().expect("probe").change_count;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");
    assert_eq!(fake.probe().expect("probe").change_count, cc);
    assert_eq!(bridge_stats(&fixture).await["g2h_image"], 0);
    assert_eq!(agent.counter_sum("typed_image_applied"), 1);
}

#[tokio::test]
async fn g2h_image_uploads_once_then_echo_snapshot_acks_without_reapply() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_image_png(&SAMPLE_PNG_1X1);

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard/image", b"", ""),
    )
    .await;
    assert_eq!(status_of(&response), 200);
    assert_eq!(body_of(&response), SAMPLE_PNG_1X1.as_slice());
    assert_eq!(bridge_stats(&fixture).await["g2h_image"], 1);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-guest-image.hash"))
            .expect("image hash"),
        file_checksum_bytes(&SAMPLE_PNG_1X1)
    );

    // The echo comes back as a fresh longpoll snapshot next tick:
    // detection dedupes by checksum, the typed apply recognises
    // its own echo by the same hash, acks id 1, and never rewrites
    // the pasteboard.
    let cc = fake.probe().expect("probe").change_count;
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        fake.probe().expect("probe").change_count,
        cc,
        "own echo must not re-apply"
    );
    assert_eq!(bridge_stats(&fixture).await["g2h_image"], 1);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id from echo"),
        "1"
    );
    assert_eq!(
        agent.counter_sum("typed_image_applied"),
        0,
        "echo path bumps no applied counter"
    );
}

#[tokio::test]
async fn g2h_multifile_dir_rejected_others_upload_and_recopy_resends() {
    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-files");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let first = scratch.join("first.txt");
    let dir = scratch.join("a-folder");
    let unicode = scratch.join("данные.bin");
    std::fs::write(&first, b"first").expect("first");
    std::fs::create_dir_all(&dir).expect("folder");
    std::fs::write(&unicode, [9_u8, 8, 7]).expect("unicode");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let copied: Vec<String> = [&first, &dir, &unicode]
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    fake.user_copy_files_filenames(&copied);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 2);
    assert_eq!(agent.counter_sum("guest_files_failed"), 1, "the dir reject");
    assert_eq!(agent.overlay_last_error(), "is-dir");

    let meta = bridge_meta(&fixture).await;
    assert_eq!(meta.kind, "files");
    assert_eq!(meta.id, 1, "server-assigned registration id");
    assert_eq!(
        meta.files,
        vec![
            reims_guest_agent::FileMetaWire {
                name: String::from("first.txt"),
                size: 5,
            },
            reims_guest_agent::FileMetaWire {
                name: String::from("данные.bin"),
                size: 3,
            },
        ],
        "original names register as one payload"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1",
        "server id recorded for echo suppression"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-guest-counter"))
            .expect("guest counter"),
        "1"
    );
    assert!(
        fixture
            .state_dir
            .join("clipboard-guest-files.hash")
            .exists(),
        "signature stored after success"
    );

    let events = event_lines(&fixture.state_dir);
    let rejects: Vec<_> = events
        .iter()
        .filter(|event| event["error"] == "is-dir")
        .collect();
    assert_eq!(rejects.len(), 1, "one visible dir reject: {events:?}");
    assert_eq!(rejects[0]["name"], "a-folder");
    assert_eq!(rejects[0]["result"], "failed");
    let g2h_stages: Vec<&str> = events
        .iter()
        .filter(|event| {
            event["dir"] == "g2h" && event["kind"] == "files" && event["result"] == "ok"
        })
        .map(|event| event["stage"].as_str().expect("stage"))
        .collect();
    assert_eq!(g2h_stages, ["started", "progress", "progress", "done"]);

    // Same copy, same cc: signature stored, nothing resends.
    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(bridge_stats(&fixture).await["g2h_files"], 1);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 2);

    // Re-copying the same files (new changeCount) uploads again
    // under the same original names (the next upload batch).
    fake.user_copy_files_filenames(&copied);
    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(
        bridge_stats(&fixture).await["g2h_files"],
        2,
        "new cc re-sends the same unchanged files"
    );
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 4);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-guest-counter"))
            .expect("guest counter"),
        "2"
    );
    let meta = bridge_meta(&fixture).await;
    assert_eq!(meta.id, 2);
    assert_eq!(meta.files[0].name, "first.txt");
}

/// The guest's own upload must never come back as a host-to-guest apply.
/// A retained longpoll meta can still name an older upload id after a
/// newer upload advanced `clipboard-host-last-id`: the id-equality guard
/// misses, and only the echo ledger's `(id, fingerprint)` pair recognizes
/// the payload. The race reproduced here: upload F (id 1), let the next
/// longpoll deliver F, then copy G - whose upload registers id 2 - and
/// assert F is not downloaded back over the fresh copy.
#[tokio::test]
async fn a_guest_files_upload_is_never_applied_back_from_a_retained_meta() {
    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-files");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let first = scratch.join("first.txt");
    std::fs::write(&first, b"first-bytes").expect("first");
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let first_path = first.to_string_lossy().into_owned();
    fake.user_copy_files_filenames(std::slice::from_ref(&first_path));

    // Tick 1: the empty slot longpolls to 304, then our upload registers
    // as payload id 1 and records it.
    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(outcome.lp_status, "304");
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 1);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );

    // Tick 2: the longpoll delivers our own payload id 1; the marker
    // equality guard already skips it.
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");

    // The user copies a new file: tick 3 uploads it as id 2 while the
    // retained meta still names id 1. The old upload must not be applied
    // back over the fresh copy.
    let second = scratch.join("second.txt");
    std::fs::write(&second, b"second-bytes").expect("second");
    let second_path = second.to_string_lossy().into_owned();
    fake.user_copy_files_filenames(std::slice::from_ref(&second_path));
    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 2);
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [second_path],
        "the fresh copy stays on the pasteboard"
    );
    assert_eq!(
        agent.counter_sum("typed_files_applied"),
        0,
        "the guest's own upload is not applied back"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "2"
    );
    let h2g: Vec<serde_json::Value> = event_lines(&fixture.state_dir)
        .into_iter()
        .filter(|event| event["dir"] == "h2g")
        .collect();
    assert!(
        h2g.is_empty(),
        "no h2g event for the guest's own upload: {h2g:?}"
    );
    assert_eq!(bridge_stats(&fixture).await["g2h_files"], 2);
}

/// Payload ids restart at 1 with every bridge session, so the guest's
/// id-scoped markers must not outlive one: the policy header's session
/// epoch announces the new session, and a new session's payload 1 with the
/// same file list as an old upload is applied instead of being mistaken
/// for that upload's echo.
#[tokio::test]
async fn a_new_bridge_session_clears_the_id_keyed_guest_markers() {
    let fixture = fixture().await;

    // Leftovers of a previous bridge session: payload 1 was our own upload
    // (echo ledger) and the host-last-id marker already consumed id 1.
    // The recorded epoch is not this bridge's, which is the restart signal.
    std::fs::write(fixture.state_dir.join("clipboard-host-last-id"), "1").expect("last id");
    std::fs::write(
        fixture.state_dir.join("clipboard-guest-files.sent"),
        "1 first.txt:11",
    )
    .expect("echo ledger");
    std::fs::write(fixture.state_dir.join("clipboard-bridge-epoch"), "1").expect("epoch");

    // The new session's first payload: id 1 again, same file identity as
    // the old upload.
    host_post_files(&fixture, &[("first.txt", b"first-bytes")]).await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        agent.counter_sum("typed_files_applied"),
        1,
        "the new session's payload 1 is applied, not mistaken for the old upload"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    let applied = fixture_home(&fixture)
        .join("ReimsClipboard-1")
        .join("first.txt");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [applied.to_string_lossy().as_ref()],
        "the new session's payload reached the pasteboard"
    );
    let epoch = std::fs::read_to_string(fixture.state_dir.join("clipboard-bridge-epoch"))
        .expect("epoch marker");
    assert_ne!(epoch, "1", "the bridge's own epoch was adopted");
    assert_ne!(epoch.parse::<u64>().expect("numeric epoch"), 0);
}

#[tokio::test]
async fn g2h_intra_batch_same_basename_takes_macos_copy_names() {
    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-files");
    // The same basename copied from two different folders in one
    // pasteboard copy: the upload keeps both files, the second under
    // the macOS ` copy` name — no stamped prefix anywhere.
    let first = scratch.join("folder-a").join("отчёт.txt");
    let second = scratch.join("folder-b").join("отчёт.txt");
    std::fs::create_dir_all(first.parent().expect("parent a")).expect("dir a");
    std::fs::create_dir_all(second.parent().expect("parent b")).expect("dir b");
    std::fs::write(&first, b"first-bytes").expect("first");
    std::fs::write(&second, b"second-bytes").expect("second");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_files_filenames(&[
        first.to_string_lossy().into_owned(),
        second.to_string_lossy().into_owned(),
    ]);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 2);
    assert_eq!(agent.counter_sum("guest_files_failed"), 0);

    let meta = bridge_meta(&fixture).await;
    assert_eq!(meta.kind, "files");
    assert_eq!(
        meta.files,
        vec![
            reims_guest_agent::FileMetaWire {
                name: String::from("отчёт.txt"),
                size: 11,
            },
            reims_guest_agent::FileMetaWire {
                name: String::from("отчёт copy.txt"),
                size: 12,
            },
        ],
        "intra-batch collision renames macOS-style, byte-exact names"
    );
    // Both payloads' bytes survive under their final names.
    let first_bytes = bridge_file_bytes(&fixture, meta.id, &meta.files[0].name).await;
    let second_bytes = bridge_file_bytes(&fixture, meta.id, &meta.files[1].name).await;
    assert_eq!(first_bytes, b"first-bytes");
    assert_eq!(second_bytes, b"second-bytes");
    // The flat share root carries no clipboard portal copies.
    assert!(
        !fixture
            ._root
            .path()
            .join("share")
            .join("отчёт.txt")
            .exists(),
        "isolated staging, not the flat share root"
    );
}

#[tokio::test]
async fn g2h_policy_files_off_rejects_once_then_uploads_after_enable() {
    let fixture = fixture().await;
    let mut policy = current_policy(&fixture);
    policy.sync_files = false;
    set_policy(&fixture, policy);

    let scratch = fixture_home(&fixture).join("guest-files");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let file = scratch.join("policy.txt");
    std::fs::write(&file, b"policy-bytes").expect("file");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_files_filenames(&[file.to_string_lossy().into_owned()]);

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304", "empty slot longpolls to 304");
    assert!(
        outcome.clip_has_files,
        "detection ran (images still allowed)"
    );
    assert_eq!(agent.counter_sum("guest_files_failed"), 1, "one reject");
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 0);
    assert_eq!(bridge_stats(&fixture).await["g2h_files"], 0);
    assert!(
        fixture
            .state_dir
            .join("clipboard-guest-files.reject")
            .exists(),
        "reject-once marker written"
    );
    assert!(
        !fixture
            .state_dir
            .join("clipboard-guest-files.hash")
            .exists(),
        "signature deliberately unstored while policy-off"
    );

    // Second tick, same copy: the marker suppresses a repeat reject.
    let _ = agent.tick().await;
    assert_eq!(agent.counter_sum("guest_files_failed"), 1);
    let events = event_lines(&fixture.state_dir);
    let policy_rejects = events
        .iter()
        .filter(|event| event["error"] == "policy-files-off")
        .count();
    assert_eq!(policy_rejects, 1, "reject-once: {events:?}");

    // Enabling files uploads this same copy on a later tick.
    let mut policy = current_policy(&fixture);
    policy.sync_files = true;
    set_policy(&fixture, policy);
    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(bridge_stats(&fixture).await["g2h_files"], 1);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 1);
    assert!(
        fixture
            .state_dir
            .join("clipboard-guest-files.hash")
            .exists(),
        "signature stored after the enabled upload"
    );
}

/// ZIP-container bytes shaped like a .docx (local-file header magic,
/// package entry names, binary tail with NUL/0xFF): the clipboard
/// chains treat file bytes as opaque, so this is the binary shape
/// that must survive both directions byte-identical.
fn docx_fixture_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"PK\x03\x04");
    bytes.extend_from_slice(&[20, 0, 0, 0, 8, 0, 0, 0]);
    bytes.extend_from_slice(b"word/document.xml");
    bytes.extend_from_slice(&[0x00, 0xFF, 0xFE, 0x01, 0x80]);
    bytes.extend_from_slice("<w:document>отчёт</w:document>".as_bytes());
    bytes.extend_from_slice(b"PK\x01\x02");
    bytes.resize(64 * 1024 + 37, 0xAB);
    bytes
}

/// First tick can lose the fixture connect race on a loaded host
/// (lp_status "000"); the next tick is the delivery one.
async fn tick_until_200(agent: &mut Agent) -> TickOutcome {
    let mut outcome = agent.tick().await;
    for _ in 0..4 {
        if outcome.lp_status == "200" {
            break;
        }
        outcome = agent.tick().await;
    }
    outcome
}

#[tokio::test]
async fn h2g_copy_with_finder_frontmost_stays_on_the_pasteboard() {
    let fixture = fixture().await;
    let bytes = docx_fixture_bytes();
    let name = "отчёт (1).docx";
    host_post_files(&fixture, &[(name, &bytes)]).await;

    // Finder is frontmost with a real front window: a clipboard copy
    // still only reaches the pasteboard. The user pastes where they
    // want; the front window is not an implicit destination.
    let folder = fixture_home(&fixture).join("FinderTarget");
    std::fs::create_dir_all(&folder).expect("target folder");
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.finder")));
    fake.set_finder_folder(Some(folder.clone()));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        std::fs::read_dir(&folder).expect("folder").count(),
        0,
        "nothing is copied into the Finder window without a paste"
    );
    let staging = fixture_home(&fixture).join("ReimsClipboard-1").join(name);
    assert_eq!(
        std::fs::read(&staging).expect("staged download"),
        bytes,
        "the UTF-8 name and docx bytes survive the download"
    );
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staging.to_string_lossy().into_owned()],
        "the files stay on the pasteboard for the user's Cmd+V"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1",
        "pasteboard apply acked like before"
    );
}

#[tokio::test]
async fn h2g_files_stay_on_the_pasteboard_when_finder_has_no_window() {
    let fixture = fixture().await;
    let bytes = docx_fixture_bytes();
    let name = "desktop-drop.docx";
    host_post_files(&fixture, &[(name, &bytes)]).await;

    // The snippet's zero-window answer is the Desktop folder itself:
    // never an implicit destination, the files stay on the pasteboard.
    let desktop = fixture_home(&fixture).join("Desktop");
    std::fs::create_dir_all(&desktop).expect("desktop dir");
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.finder")));
    fake.set_finder_folder(Some(desktop.clone()));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    assert!(
        !desktop.join(name).exists(),
        "nothing materializes on the Desktop without a paste"
    );
    let staged = fixture_home(&fixture).join("ReimsClipboard-1").join(name);
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().into_owned()],
        "the files stay on the pasteboard for Cmd+V"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
}

#[tokio::test]
async fn h2g_drag_drop_keeps_the_pasteboard_for_the_restored_pre_click() {
    // Regression: a host drop onto the DESKTOP must not be consumed by
    // the Finder-folder delivery. The host's restored pre-click focuses
    // the exact drop point (the Desktop, or a Finder window) right
    // before Cmd+V, so a `drag` payload has to stay on the pasteboard;
    // delivering into the front window folder first cleared it and made
    // desktop drops land in whichever window happened to be open.
    let fixture = fixture().await;
    let name = "desktop-drop.txt";
    host_post_files_with_method(&fixture, &[(name, b"drop-bytes")], Some("drag")).await;

    let home = fixture_home(&fixture);
    let finder_folder = home.join("FinderTarget");
    std::fs::create_dir_all(&finder_folder).expect("finder folder");
    // The Desktop exists too: the old delivery still preferred the
    // front Finder window, so this is the failing shape.
    std::fs::create_dir_all(home.join("Desktop")).expect("desktop dir");
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.finder")));
    fake.set_finder_folder(Some(finder_folder.clone()));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged = home.join("ReimsClipboard-1").join(name);
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().into_owned()],
        "a drag stays on the pasteboard for the pre-click + Cmd+V"
    );
    assert_eq!(
        std::fs::read_dir(&finder_folder).expect("folder").count(),
        0,
        "nothing is delivered into the front Finder window behind the drop point"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
}

#[tokio::test]
async fn h2g_copy_files_stay_on_the_pasteboard_when_finder_is_not_frontmost() {
    let fixture = fixture().await;
    let bytes = docx_fixture_bytes();
    let name = "picked.docx";
    host_post_files_with_method(&fixture, &[(name, &bytes)], Some("copy")).await;

    let desktop = fixture_home(&fixture).join("Desktop");
    std::fs::create_dir_all(&desktop).expect("desktop dir");
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.TextEdit")));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    assert!(
        !desktop.join(name).exists(),
        "a launcher send never lands on the Desktop without a paste"
    );
    let staged = fixture_home(&fixture).join("ReimsClipboard-1").join(name);
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().into_owned()],
        "the files stay on the pasteboard for the follow-up Cmd+V"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
}

#[tokio::test]
async fn h2g_copy_files_fall_back_to_the_share_without_a_desktop_session() {
    let fixture = fixture().await;
    let bytes = docx_fixture_bytes();
    let name = "headless.docx";
    host_post_files_with_method(&fixture, &[(name, &bytes)], Some("copy")).await;

    // No Desktop folder and no working pasteboard (no desktop
    // session); the mounted share is the fallback so the payload is
    // never lost.
    let share = fixture_home(&fixture).join("ReimsShare");
    std::fs::create_dir_all(&share).expect("share dir");
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.TextEdit")));
    let mut agent = agent_boxed(&fixture, Box::new(UnusablePasteboard(Arc::clone(&fake))));

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        std::fs::read(share.join(name)).expect("delivered into the share"),
        bytes
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
}

#[tokio::test]
async fn h2g_docx_to_textedit_keeps_the_pasteboard_delivery() {
    let fixture = fixture().await;
    let bytes = docx_fixture_bytes();
    let name = "отчёт (1).docx";
    host_post_files(&fixture, &[(name, &bytes)]).await;

    // A resolvable Finder folder must be ignored when Finder is not
    // frontmost, and with no Desktop folder (no desktop session) and no
    // mounted share, TextEdit receives the pasteboard file references
    // exactly as before.
    let folder = fixture_home(&fixture).join("FinderTarget");
    std::fs::create_dir_all(&folder).expect("target folder");
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.TextEdit")));
    fake.set_finder_folder(Some(folder.clone()));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged = fixture_home(&fixture).join("ReimsClipboard-1").join(name);
    assert_eq!(
        std::fs::read(&staged).expect("staged download"),
        bytes,
        "binary docx bytes survive the base64 + download round trip"
    );
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().into_owned()],
        "with no Desktop and no share the pasteboard stays the delivery"
    );
    assert_eq!(
        std::fs::read_dir(&folder).expect("folder").count(),
        0,
        "nothing was copied into the Finder folder behind TextEdit's back"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
}

#[tokio::test]
async fn g2h_docx_with_spaces_cyrillic_and_parens_uploads_byte_identical() {
    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-docs");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let bytes = docx_fixture_bytes();
    let file = scratch.join("мой отчёт (final).docx");
    std::fs::write(&file, &bytes).expect("docx fixture");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_files_filenames(&[file.to_string_lossy().into_owned()]);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 1);
    assert_eq!(agent.counter_sum("guest_files_failed"), 0);

    let meta = bridge_meta(&fixture).await;
    assert_eq!(meta.kind, "files");
    assert_eq!(
        meta.files,
        vec![reims_guest_agent::FileMetaWire {
            name: String::from("мой отчёт (final).docx"),
            size: u64::try_from(bytes.len()).expect("size"),
        }],
        "the original spaced docx name registers as one files payload"
    );
    let downloaded = bridge_file_bytes(&fixture, meta.id, &meta.files[0].name).await;
    assert_eq!(downloaded, bytes, "docx bytes round-trip guest-to-host");
}

/// Sorted file names directly inside `dir` (non-recursive).
fn dir_file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("list dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn h2g_two_consecutive_files_payloads_are_isolated_on_the_pasteboard_path() {
    let fixture = fixture().await;
    let home = fixture_home(&fixture);
    host_post_files(&fixture, &[("first.txt", b"first-bytes")]).await;

    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.TextEdit")));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged_first = home.join("ReimsClipboard-1").join("first.txt");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged_first.to_string_lossy().into_owned()],
        "first payload on the pasteboard"
    );

    // The second payload carries only its own file: the first
    // payload's staging dir is pruned (only the current dir is
    // kept) and the pasteboard references nothing of payload 1.
    host_post_files(&fixture, &[("second.png", b"png-bytes")]).await;
    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged_second_dir = home.join("ReimsClipboard-2");
    let staged_second = staged_second_dir.join("second.png");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged_second.to_string_lossy().into_owned()],
        "second payload replaces the first wholesale, no accumulation"
    );
    assert_eq!(
        dir_file_names(&staged_second_dir),
        ["second.png"],
        "staging holds exactly the current payload"
    );
    assert!(
        !home.join("ReimsClipboard-1").exists(),
        "previous payload staging pruned to only-current"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 2);

    // The journal records the pasteboard destination (frontmost app).
    let events = event_lines(&fixture.state_dir);
    let done = events
        .iter()
        .find(|event| {
            event["dir"] == "h2g"
                && event["kind"] == "files"
                && event["name"] == "second.png"
                && event["stage"] == "done"
                && event["result"] == "ok"
        })
        .expect("second payload done event");
    assert_eq!(done["dest"], "com.apple.TextEdit");
}

#[tokio::test]
async fn h2g_two_consecutive_files_payloads_stay_isolated_on_the_pasteboard_with_finder_frontmost()
{
    let fixture = fixture().await;
    let home = fixture_home(&fixture);
    let folder = home.join("FinderTarget");
    std::fs::create_dir_all(&folder).expect("target folder");
    host_post_files(&fixture, &[("first.txt", b"first-bytes")]).await;

    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.finder")));
    fake.set_finder_folder(Some(folder.clone()));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged_first = home.join("ReimsClipboard-1").join("first.txt");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged_first.to_string_lossy().into_owned()],
        "first payload on the pasteboard"
    );
    assert_eq!(
        std::fs::read_dir(&folder).expect("folder").count(),
        0,
        "nothing delivered into the Finder window"
    );

    // The second payload carries only its own file: the first
    // payload's staging dir is pruned (only the current dir is
    // kept) and the pasteboard references nothing of payload 1.
    host_post_files(&fixture, &[("second.png", b"png-bytes")]).await;
    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged_second_dir = home.join("ReimsClipboard-2");
    let staged_second = staged_second_dir.join("second.png");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged_second.to_string_lossy().into_owned()],
        "second payload replaces the first wholesale, no accumulation"
    );
    assert_eq!(
        dir_file_names(&staged_second_dir),
        ["second.png"],
        "staging holds exactly the current payload"
    );
    assert!(
        !home.join("ReimsClipboard-1").exists(),
        "previous payload staging pruned to only-current"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 2);
    assert_eq!(
        std::fs::read_dir(&folder).expect("folder").count(),
        0,
        "still nothing delivered into the Finder window"
    );

    // The journal records the pasteboard destination (frontmost app).
    let events = event_lines(&fixture.state_dir);
    let done = events
        .iter()
        .find(|event| {
            event["dir"] == "h2g"
                && event["kind"] == "files"
                && event["name"] == "second.png"
                && event["stage"] == "done"
                && event["result"] == "ok"
        })
        .expect("second payload done event");
    assert_eq!(done["dest"], "com.apple.finder");
}

#[tokio::test]
async fn h2g_minimized_finder_window_is_never_a_delivery_target() {
    // Owner repro: click the desktop (Finder windows minimize), then bring
    // a file over from the host. AppleScript's Finder `windows` count
    // includes minimized windows, so `finder_frontmost_folder` can still
    // answer the last front window's folder; a copy must not be delivered
    // there anyway - it only reaches the pasteboard, and the user's paste
    // goes where they click.
    let fixture = fixture().await;
    let name = "desktop-expected.txt";
    host_post_files_with_method(&fixture, &[(name, b"payload")], Some("copy")).await;

    let home = fixture_home(&fixture);
    let desktop = home.join("Desktop");
    std::fs::create_dir_all(&desktop).expect("desktop");
    let minimized_window = home.join("MinimizedFinderWindow");
    std::fs::create_dir_all(&minimized_window).expect("window folder");

    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.finder")));
    fake.set_finder_folder(Some(minimized_window.clone()));
    let mut agent = agent(&fixture, &fake);

    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        std::fs::read_dir(&minimized_window)
            .expect("folder")
            .count(),
        0,
        "a minimized Finder window is not a delivery target"
    );
    assert!(
        !desktop.join(name).exists(),
        "nothing materializes on the Desktop either"
    );
    let staged = home.join("ReimsClipboard-1").join(name);
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().into_owned()],
        "the copy waits on the pasteboard for the user's paste"
    );
}

#[tokio::test]
async fn docx_large_with_live_name_round_trips_both_directions() {
    // The live failure shape: a ~2.7 MiB .docx whose name carries
    // digits, Cyrillic, spaces and parentheses. 2.7 MiB sits above
    // the 2 MiB small-upload deadline tier, so the upload takes
    // the large-transfer path exactly like the live copy did.
    let fixture = fixture().await;
    let name = "1797087685-мой отчёт (Copy).docx";
    let mut bytes = docx_fixture_bytes();
    bytes.resize(2_700_001, 0xCD);

    // Host -> guest first.
    host_post_files(&fixture, &[(name, &bytes)]).await;
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some(String::from("com.apple.TextEdit")));
    let mut agent = agent(&fixture, &fake);
    let outcome = tick_until_200(&mut agent).await;
    assert_eq!(outcome.lp_status, "200");
    let staged = fixture_home(&fixture).join("ReimsClipboard-1").join(name);
    assert_eq!(
        std::fs::read(&staged).expect("staged large docx"),
        bytes,
        "host-to-guest large docx is byte-identical"
    );

    // Guest -> host with the same name and size class.
    let scratch = fixture_home(&fixture).join("guest-docs");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let file = scratch.join(name);
    std::fs::write(&file, &bytes).expect("guest docx fixture");
    fake.user_copy_files_filenames(&[file.to_string_lossy().into_owned()]);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 1);
    assert_eq!(agent.counter_sum("guest_files_failed"), 0);

    let meta = bridge_meta(&fixture).await;
    assert_eq!(meta.kind, "files");
    assert_eq!(
        meta.files,
        vec![reims_guest_agent::FileMetaWire {
            name: name.to_owned(),
            size: u64::try_from(bytes.len()).expect("size"),
        }],
        "the original large docx name registers as one files payload"
    );
    let downloaded = bridge_file_bytes(&fixture, meta.id, &meta.files[0].name).await;
    assert_eq!(downloaded, bytes, "guest-to-host large docx round-trips");

    // The journal records the host clipboard as the g2h destination.
    let events = event_lines(&fixture.state_dir);
    let done = events
        .iter()
        .find(|event| {
            event["dir"] == "g2h"
                && event["kind"] == "files"
                && event["name"] == name
                && event["stage"] == "done"
                && event["result"] == "ok"
        })
        .expect("g2h done event");
    assert_eq!(done["dest"], "host clipboard");
}

#[tokio::test]
async fn g2h_upload_retries_a_dropped_first_attempt() {
    // The live .docx failure shape: the portal POST dies in
    // flight (here the proxy accepts the body then closes without
    // answering). The upload must retry in place and land, not
    // surface a single-attempt `upload-failed` to the panel.
    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-docs");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let bytes = docx_fixture_bytes();
    let file = scratch.join("1797087685-___- Copy.docx");
    std::fs::write(&file, &bytes).expect("docx fixture");

    let proxy = spawn_proxy(
        fixture.address,
        ProxyMode::DropFirstUpload,
        fixture.state_dir.clone(),
    )
    .await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_via(&fixture, &fake, proxy.address);
    fake.user_copy_files_filenames(&[file.to_string_lossy().into_owned()]);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(
        agent.counter_sum("guest_files_uploaded"),
        1,
        "the dropped first attempt retried to success in the same tick"
    );
    assert_eq!(agent.counter_sum("guest_files_failed"), 0);

    let meta = bridge_meta(&fixture).await;
    assert_eq!(meta.files.len(), 1);
    let downloaded = bridge_file_bytes(&fixture, meta.id, &meta.files[0].name).await;
    assert_eq!(downloaded, bytes, "retried upload is byte-identical");
}

#[cfg(unix)]
#[tokio::test]
async fn g2h_unreadable_docx_fails_visibly_and_never_registers() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture().await;
    let scratch = fixture_home(&fixture).join("guest-docs");
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let file = scratch.join("locked.docx");
    std::fs::write(&file, docx_fixture_bytes()).expect("docx fixture");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))
        .expect("lock the source");

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);
    fake.user_copy_files_filenames(&[file.to_string_lossy().into_owned()]);

    let outcome = agent.tick().await;
    assert!(outcome.clip_has_files);
    assert_eq!(agent.counter_sum("guest_files_failed"), 1);
    assert_eq!(agent.counter_sum("guest_files_uploaded"), 0);
    assert_eq!(
        bridge_stats(&fixture).await["g2h_files"],
        0,
        "an unreadable source never becomes a payload"
    );
    let events = event_lines(&fixture.state_dir);
    let failures: Vec<_> = events
        .iter()
        .filter(|event| event["error"] == "upload-failed")
        .collect();
    assert_eq!(failures.len(), 1, "one visible failure: {events:?}");
    assert_eq!(failures[0]["name"], "locked.docx");
    assert_eq!(failures[0]["result"], "failed");

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))
        .expect("unlock for cleanup");
}

#[tokio::test]
async fn h2g_files_cancel_during_download_leaves_pasteboard_and_removes_part() {
    let fixture = fixture().await;
    let payload = vec![9_u8; 8192];
    host_post_files(&fixture, &[("cancel-target.bin", &payload)]).await;
    let proxy = spawn_proxy(
        fixture.address,
        ProxyMode::DribbleBytes,
        fixture.state_dir.clone(),
    )
    .await;

    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("keep me");
    let mut agent = agent_via(&fixture, &fake, proxy.address);
    let cc_before = fake.probe().expect("probe").change_count;

    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        fake.probe().expect("probe").change_count,
        cc_before,
        "cancelled download must not touch the pasteboard"
    );
    assert_eq!(fake.text().expect("text").as_deref(), Some("keep me"));
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "host_last_id not recorded"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-cancelled"))
            .expect("cancelled marker"),
        "1"
    );
    assert_eq!(agent.counter_sum("typed_files_failed"), 1);
    assert_eq!(agent.counter_sum("typed_files_applied"), 0);
    assert_eq!(agent.overlay_last_error(), "cancelled");

    let staged_dir = fixture_home(&fixture).join("ReimsClipboard-1");
    assert!(
        !staged_dir.join("cancel-target.bin").exists(),
        "no final file after cancel"
    );
    assert!(
        !staged_dir.join("cancel-target.bin.part").exists(),
        ".part removed after cancel"
    );

    let events = event_lines(&fixture.state_dir);
    let last = events.last().expect("cancel event");
    assert_eq!(last["dir"], "h2g");
    assert_eq!(last["kind"], "files");
    assert_eq!(last["result"], "failed");
    assert_eq!(last["error"], "cancelled");
    assert_eq!(last["stage"], "done");
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("overlay-state.json"))
            .expect("overlay state"),
    )
    .expect("overlay state parses");
    assert_eq!(state["transfer"], serde_json::Value::Null);

    // The cancelled id is not re-downloaded on later ticks.
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "304");
    assert_eq!(
        proxy
            .bytes_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "cancelled marker blocks re-download"
    );
}

#[tokio::test]
async fn h2g_files_timeout_after_write_probe_verifies_landed_set() {
    let fixture = fixture().await;
    host_post_files(&fixture, &[("landed.txt", b"landed-bytes")]).await;

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_boxed(
        &fixture,
        Box::new(LandedThenFailPasteboard(Arc::clone(&fake))),
    );
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    let staged = fixture_home(&fixture)
        .join("ReimsClipboard-1")
        .join("landed.txt");
    assert_eq!(
        fake.probe().expect("probe").file_paths(),
        [staged.to_string_lossy().as_ref()],
        "the timed-out write actually landed"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.counter_sum("typed_files_applied"), 1);
    assert_eq!(agent.counter_sum("typed_files_failed"), 0);
}

#[tokio::test]
async fn h2g_files_timeout_after_write_probe_refuses_foreign_set() {
    let fixture = fixture().await;
    host_post_files(&fixture, &[("expected.txt", b"expected-bytes")]).await;

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_boxed(&fixture, Box::new(WrongFilesPasteboard(Arc::clone(&fake))));
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(agent.counter_sum("typed_files_applied"), 0);
    assert_eq!(agent.counter_sum("typed_files_failed"), 1);
    assert!(
        !fixture.state_dir.join("clipboard-host-last-id").exists(),
        "host_last_id not recorded for a foreign write"
    );
}

#[tokio::test]
async fn h2g_image_timeout_after_write_probe_verifies_checksum() {
    let fixture = fixture().await;
    host_post_image(&fixture, &SAMPLE_PNG_1X1).await;

    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_boxed(
        &fixture,
        Box::new(LandedThenFailPasteboard(Arc::clone(&fake))),
    );
    let outcome = agent.tick().await;
    assert_eq!(outcome.lp_status, "200");
    assert_eq!(
        fake.image_png().expect("image").as_deref(),
        Some(SAMPLE_PNG_1X1.as_slice())
    );
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-host-last-id"))
            .expect("host_last_id"),
        "1"
    );
    assert_eq!(agent.counter_sum("typed_image_applied"), 1);
    assert_eq!(agent.counter_sum("typed_image_failed"), 0);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("clipboard-guest-image.hash"))
            .expect("echo seed"),
        file_checksum_bytes(&SAMPLE_PNG_1X1)
    );
}

// --- Phase 2c: queued typing / staged paste against the real bridge ---

use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

/// Host-side queued typing post, as the launcher sends it.
async fn host_queue_input(fixture: &Fixture, text: &str) {
    let response = raw_request(
        fixture.address,
        &http_request("POST", "/input/type", text.as_bytes(), ""),
    )
    .await;
    assert_eq!(status_of(&response), 204, "input queue post refused");
}

fn read_state(fixture: &Fixture, name: &str) -> String {
    std::fs::read_to_string(fixture.state_dir.join(name)).expect("state file")
}

/// The host-side paste presser: polls `/input/paste-pending`, claims
/// and confirms every staged seq like the launcher does, and records
/// the pasteboard text visible at claim time (the staged content a
/// real Cmd+V would read).
struct Presser {
    stop: Arc<AtomicBool>,
    staged_seen: Arc<std::sync::Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Presser {
    fn drop(&mut self) {
        self.stop.store(true, AtomicOrdering::SeqCst);
        self.task.abort();
    }
}

fn spawn_presser(fixture: &Fixture, fake: Option<Arc<FakePasteboard>>) -> Presser {
    let stop = Arc::new(AtomicBool::new(false));
    let staged_seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let address = fixture.address;
    let task_stop = Arc::clone(&stop);
    let task_seen = Arc::clone(&staged_seen);
    let task = tokio::spawn(async move {
        while !task_stop.load(AtomicOrdering::SeqCst) {
            let response = raw_request(
                address,
                &http_request("GET", "/input/paste-pending", b"", ""),
            )
            .await;
            let pending = String::from_utf8_lossy(body_of(&response))
                .trim()
                .to_owned();
            if let Ok(seq) = pending.parse::<u64>() {
                if let Some(fake) = &fake
                    && let Ok(Some(text)) = fake.text()
                {
                    task_seen
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(text);
                }
                let claim = format!("{seq}:test-presser");
                let _ = raw_request(
                    address,
                    &http_request("POST", "/input/paste-claim", claim.as_bytes(), ""),
                )
                .await;
                let _ = raw_request(
                    address,
                    &http_request("POST", "/input/paste-done", claim.as_bytes(), ""),
                )
                .await;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
    Presser {
        stop,
        staged_seen,
        task,
    }
}

/// An agent whose staged-paste hold does not really wait.
fn agent_no_hold(fixture: &Fixture, fake: &Arc<FakePasteboard>) -> Agent {
    agent(fixture, fake).with_paste_hold_sleeper(|_| {})
}

#[tokio::test]
async fn queued_unicode_emoji_is_staged_confirmed_and_buffer_restored() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("исходный буфер пользователя");
    let mut agent = agent_no_hold(&fixture, &fake);
    let presser = spawn_presser(&fixture, Some(Arc::clone(&fake)));

    host_queue_input(&fixture, "привет, мир 🚀✨").await;
    let _ = agent.tick().await;

    let seen = presser
        .staged_seen
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    assert!(
        seen.contains(&String::from("привет, мир 🚀✨")),
        "the presser must see the staged unicode text, saw {seen:?}"
    );
    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("исходный буфер пользователя"),
        "the original buffer is restored after the paste"
    );
    assert_eq!(agent.counter_sum("input_typed"), 1);
    assert_eq!(agent.counter_sum("input_failed"), 0);
    assert_eq!(agent.counter_sum("input_wedged"), 0);
    assert_eq!(read_state(&fixture, "input-last-error"), "ok");
    assert_eq!(read_state(&fixture, "paste-seq.count"), "1");
    assert!(
        !fixture.state_dir.join("paste-snap").exists(),
        "snapshot files never survive a successful paste cycle"
    );
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/input/paste-pending", b"", ""),
    )
    .await;
    assert_eq!(
        body_of(&response),
        b"done:1",
        "the bridge confirms the paste"
    );
}

/// A queued typing round journals one host-to-guest text event
/// stamped `typing` (never `copy`): the panel chip distinguishes
/// text the agent typed itself from a clipboard capture.
#[tokio::test]
async fn queued_typing_journals_a_typing_method_event() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("mine");
    let mut agent = agent_no_hold(&fixture, &fake);
    let _presser = spawn_presser(&fixture, None);

    host_queue_input(&fixture, "typed words").await;
    let _ = agent.tick().await;

    assert_eq!(agent.counter_sum("input_typed"), 1);
    let events = event_lines(&fixture.state_dir);
    let typing: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["kind"] == "text")
        .collect();
    assert_eq!(
        typing.len(),
        1,
        "one journal event for the round: {events:?}"
    );
    assert_eq!(typing[0]["dir"], "h2g");
    assert_eq!(typing[0]["method"], "typing");
    assert_eq!(typing[0]["result"], "ok");
    assert_eq!(typing[0]["bytes"], 11);
}

#[tokio::test]
async fn queued_typing_preserves_the_users_file_buffer() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent_no_hold(&fixture, &fake);
    let presser = spawn_presser(&fixture, None);

    // The user's file copy sits under an echo-staged dir so the tick's
    // guest-files detection keeps its hands off it (the ordering pin
    // in the phase-2a tests uses the same shape).
    let staged_dir = fixture_home(&fixture).join("ReimsClipboard-99");
    std::fs::create_dir_all(&staged_dir).expect("staged dir");
    let one = staged_dir.join("user-one.txt");
    let two = staged_dir.join("user-two.txt");
    std::fs::write(&one, b"one").expect("write one");
    std::fs::write(&two, b"two").expect("write two");
    let paths = vec![
        one.to_string_lossy().into_owned(),
        two.to_string_lossy().into_owned(),
    ];
    fake.user_copy_files_filenames(&paths);

    host_queue_input(&fixture, "typed over files").await;
    let _ = agent.tick().await;

    let probe = fake.probe().expect("probe");
    assert_eq!(
        probe.file_paths(),
        paths.as_slice(),
        "the file buffer survives the staged inject"
    );
    assert_eq!(fake.text().expect("text"), None);
    assert_eq!(agent.counter_sum("input_typed"), 1);
    assert_eq!(read_state(&fixture, "input-last-error"), "ok");
    assert!(!fixture.state_dir.join("paste-snap").exists());
    drop(presser);
}

#[tokio::test]
async fn staged_hold_follows_the_frontmost_bundle_id() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost_bundle_id(Some("org.alacritty".to_owned()));
    let holds = Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    let recorded = Arc::clone(&holds);
    let mut agent = agent(&fixture, &fake).with_paste_hold_sleeper(move |hold| {
        recorded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(hold);
    });
    let presser = spawn_presser(&fixture, None);

    host_queue_input(&fixture, "terminal text").await;
    let _ = agent.tick().await;
    assert_eq!(
        holds
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone(),
        vec![Duration::from_millis(1200)],
        "a terminal frontmost holds 1.2 s (recorded, not waited out)"
    );

    fake.set_frontmost_bundle_id(Some("com.apple.finder".to_owned()));
    host_queue_input(&fixture, "finder text").await;
    let _ = agent.tick().await;
    assert_eq!(
        holds
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone(),
        vec![Duration::from_millis(1200), Duration::from_secs(1)],
        "any other frontmost holds the default 1.0 s"
    );
    assert_eq!(agent.counter_sum("input_typed"), 2);
    drop(presser);
}

#[tokio::test]
async fn restore_is_skipped_when_the_user_copies_during_the_hold() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("original buffer");
    let acted = Arc::new(AtomicBool::new(false));
    let acted_clone = Arc::clone(&acted);
    let fake_clone = Arc::clone(&fake);
    let mut agent = agent(&fixture, &fake).with_paste_hold_sleeper(move |_hold| {
        if !acted_clone.swap(true, AtomicOrdering::SeqCst) {
            fake_clone.user_copy_text("user copy during hold");
        }
    });
    let presser = spawn_presser(&fixture, None);

    host_queue_input(&fixture, "queued text").await;
    let _ = agent.tick().await;

    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("user copy during hold"),
        "the changeCount moved, so the restore kept the user's copy"
    );
    assert_eq!(agent.counter_sum("input_typed"), 1);
    assert_eq!(agent.counter_sum("input_failed"), 0);
    assert_eq!(read_state(&fixture, "input-last-error"), "ok");
    assert!(
        !fixture.state_dir.join("paste-snap").exists(),
        "kept-user-copy still retires the snapshot dir"
    );
    drop(presser);
}

#[tokio::test]
async fn wedged_snapshot_is_quarantined_and_the_next_inject_proceeds() {
    // Policy disabled isolates the staged machine (the drain and the
    // paste signal run regardless, like the shell): no legacy/typed
    // clipboard step touches the pasteboard around the injects.
    let fixture = fixture_with_policy(Some(ClipboardPolicy {
        enabled: false,
        ..ClipboardPolicy::default()
    }))
    .await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("original buffer");
    let mut agent = agent_no_hold(&fixture, &fake);
    let presser = spawn_presser(&fixture, None);
    let snap_dir = fixture.state_dir.join("paste-snap");

    fake.set_restore_fails(true);
    host_queue_input(&fixture, "first typed").await;
    let _ = agent.tick().await;
    assert!(
        snap_dir.join("manifest.txt").exists(),
        "a failed restore retains the snapshot for the next inject"
    );
    assert_eq!(agent.counter_sum("input_wedged"), 0);
    assert_eq!(agent.counter_sum("input_failed"), 1);
    assert_eq!(agent.counter_sum("input_typed"), 1);
    assert_eq!(read_state(&fixture, "input-last-error"), "restore-failed");

    host_queue_input(&fixture, "second typed").await;
    let _ = agent.tick().await;
    let wedged: Vec<PathBuf> = std::fs::read_dir(&fixture.state_dir)
        .expect("state dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("paste-snap.wedged."))
        })
        .collect();
    assert_eq!(wedged.len(), 1, "one quarantined snapshot: {wedged:?}");
    let quarantined_manifest =
        std::fs::read_to_string(wedged[0].join("manifest.txt")).expect("wedged manifest");
    assert!(
        quarantined_manifest.contains("public.utf8-plain-text"),
        "the wedged snapshot keeps its flavour types: {quarantined_manifest:?}"
    );
    let quarantined_bins: Vec<Vec<u8>> = std::fs::read_dir(&wedged[0])
        .expect("wedged dir")
        .flatten()
        .map(|entry| std::fs::read(entry.path()).expect("wedged bin"))
        .collect();
    assert!(
        quarantined_bins.contains(&b"original buffer".to_vec()),
        "the wedged snapshot preserves the previous buffer bytes: {quarantined_bins:?}"
    );
    assert_eq!(agent.counter_sum("input_wedged"), 1);
    assert_eq!(
        agent.counter_sum("input_typed"),
        2,
        "the quarantining inject proceeded with a fresh stage"
    );
    assert!(
        snap_dir.join("manifest.txt").exists(),
        "second snapshot retained"
    );

    fake.set_restore_fails(false);
    host_queue_input(&fixture, "third typed").await;
    let _ = agent.tick().await;
    assert_eq!(
        agent.counter_sum("input_typed"),
        3,
        "the next inject is not blocked"
    );
    assert_eq!(agent.counter_sum("input_wedged"), 1);
    assert_eq!(read_state(&fixture, "input-last-error"), "ok");
    assert!(!snap_dir.exists(), "healthy cycle retires the snapshot dir");
    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("first typed"),
        "the retained snapshot restored before the third stage"
    );
    drop(presser);
}

/// The retained snapshot's changeCount lives in `staged-cc` only: a stray
/// `manifest` file (the removed compatibility layout) must not override it
/// and suppress the restore of the previous clipboard.
#[tokio::test]
async fn a_stray_manifest_cc_does_not_override_staged_cc() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("saved buffer");
    let mut agent = agent_no_hold(&fixture, &fake);
    let presser = spawn_presser(&fixture, None);
    let snap_dir = fixture.state_dir.join("paste-snap");
    std::fs::create_dir_all(&snap_dir).expect("snap dir");
    std::fs::write(
        snap_dir.join("manifest.txt"),
        format!("0\t{}\tbin0\n", reims_guest_agent::TYPE_STRING),
    )
    .expect("manifest");
    std::fs::write(snap_dir.join("bin0"), b"saved buffer").expect("bin");
    let cc = fake.probe().expect("probe").change_count;
    std::fs::write(snap_dir.join("staged-cc"), cc.to_string()).expect("staged cc");
    // The shell-era cc file: valid but stale (the pasteboard did not move).
    std::fs::write(snap_dir.join("manifest"), (cc + 1).to_string()).expect("legacy cc");

    host_queue_input(&fixture, "next typed").await;
    let _ = agent.tick().await;

    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("saved buffer"),
        "staged-cc restores the retained snapshot; a stray manifest cc must not suppress it"
    );
    assert!(!snap_dir.exists(), "a restored snapshot is retired");
    drop(presser);
}

#[tokio::test]
async fn stage_failure_falls_back_to_the_keystroke_runner() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("keep me");
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let verdict = Arc::new(AtomicBool::new(true));
    let seen_clone = Arc::clone(&seen);
    let verdict_clone = Arc::clone(&verdict);
    let mut agent = agent(&fixture, &fake).with_keystroke_runner(move |path| {
        seen_clone
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(std::fs::read_to_string(path).expect("staged text file"));
        verdict_clone.load(AtomicOrdering::SeqCst)
    });
    fake.set_snapshot_fails(true);

    host_queue_input(&fixture, "fallback 🚀 text").await;
    let _ = agent.tick().await;
    assert_eq!(
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone(),
        vec![String::from("fallback 🚀 text")],
        "the fallback runs over the decoded queued text"
    );
    assert_eq!(agent.counter_sum("input_typed"), 1);
    assert_eq!(agent.counter_sum("input_failed"), 0);
    assert_eq!(read_state(&fixture, "input-last-error"), "ok");
    assert_eq!(
        fake.text().expect("text").as_deref(),
        Some("keep me"),
        "a stage that failed before the clear leaves the buffer alone"
    );
    assert!(!fixture.state_dir.join("paste-snap").exists());

    verdict.store(false, AtomicOrdering::SeqCst);
    host_queue_input(&fixture, "second fallback").await;
    let _ = agent.tick().await;
    assert_eq!(agent.counter_sum("input_typed"), 1);
    assert_eq!(agent.counter_sum("input_failed"), 1);
    assert_eq!(read_state(&fixture, "input-last-error"), "keystroke-failed");
}

#[tokio::test]
async fn empty_drain_is_a_noop() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.user_copy_text("untouched");
    let mut agent = agent(&fixture, &fake);
    let cc_before = fake.probe().expect("probe").change_count;

    let _ = agent.tick().await;

    assert_eq!(
        fake.probe().expect("probe").change_count,
        cc_before,
        "an empty drain never touches the pasteboard"
    );
    assert_eq!(fake.text().expect("text").as_deref(), Some("untouched"));
    assert_eq!(agent.counter_sum("input_typed"), 0);
    assert_eq!(agent.counter_sum("input_failed"), 0);
    assert_eq!(agent.counter_sum("input_wedged"), 0);
    assert!(!fixture.state_dir.join("paste-snap").exists());
    assert!(!fixture.state_dir.join("input-type.txt").exists());
    assert!(!fixture.state_dir.join("input-last-error").exists());
}
