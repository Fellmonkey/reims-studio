#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! Phase-2e supervision integration against the real
//! `reims-guest-bridge` server: the frontmost identity report
//! round-trips through `POST /active-window`, and the wingeom /
//! overlayd lifecycles run against fake helper shell scripts in a
//! temporary state dir (unix only — the helpers are shell scripts
//! and the FIFO/`ps`/`kill -0` lifecycle is unix; off unix the
//! starters are inert no-ops and only the platform-independent
//! identity/shutdown paths run).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use reims_guest_agent::{
    Agent, AgentConfig, FakePasteboard, FrontmostApp, MountBackend, Pasteboard, PasteboardError,
    PasteboardSnapshot, Probe, SnapshotFlavor,
};
use reims_guest_bridge::{BridgeConfig, BridgeError, serve_on};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        self.0.frontmost_bundle_id()
    }

    fn frontmost(&self) -> Result<Option<FrontmostApp>, PasteboardError> {
        self.0.frontmost()
    }

    fn finder_frontmost_folder(&self) -> Result<Option<std::path::PathBuf>, PasteboardError> {
        self.0.finder_frontmost_folder()
    }
}

/// A mount backend that never mounts anything (the tick's mount
/// cadence must stay inert in these scenarios).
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

struct Fixture {
    _root: tempfile::TempDir,
    address: SocketAddr,
    state_dir: PathBuf,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let share = root.path().join("share");
    let state_dir = root.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("state dir");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let config = BridgeConfig::new(0, "secret", share);
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _root: root,
        address,
        state_dir,
        server,
    }
}

fn agent(fixture: &Fixture, fake: &Arc<FakePasteboard>) -> Agent {
    let config = AgentConfig::loopback(fixture.address, "secret", fixture.state_dir.clone())
        .with_longpoll_wait_secs(0);
    Agent::new(config, Box::new(SharedPasteboard(Arc::clone(fake))))
        .with_mount_backend(Arc::new(NoMountBackend))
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

async fn raw_request(address: SocketAddr, raw: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream.write_all(raw).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    response
}

/// The bridge's current active-window report (`GET /active-window`),
/// `None` while nothing was ever posted (404).
async fn active_window(fixture: &Fixture) -> Option<String> {
    let response = raw_request(fixture.address, &http_request("GET", "/active-window", b"")).await;
    let text = String::from_utf8_lossy(&response);
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status line");
    if status == 404 {
        return None;
    }
    assert_eq!(status, 200, "active-window read refused: {text}");
    let body = text
        .split("\r\n\r\n")
        .nth(1)
        .expect("response body")
        .to_owned();
    Some(body)
}

#[cfg(unix)]
async fn wait_for(mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
fn pidfile_pid(state_dir: &Path, name: &str) -> Option<u32> {
    let text = std::fs::read_to_string(state_dir.join(name)).ok()?;
    text.trim_end_matches(['\r', '\n']).parse().ok()
}

#[cfg(unix)]
fn write_executable(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(path, script).expect("write fake helper");
    let mut permissions = std::fs::metadata(path)
        .expect("fake helper stat")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("fake helper chmod");
}

#[cfg(unix)]
fn process_running(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn kill_process(pid: u32) {
    let status = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("kill spawn");
    assert!(status.success(), "kill -9 {pid} refused");
}

/// A wingeom lookalike with the real helper's JSON-line shape
/// (`wingeom.swift`): a burst of three window-list lines (the
/// reader must forward only the first inside the throttle
/// second), a non-JSON line (dropped by the `{` filter), then one
/// more line after the throttle, then it idles.
#[cfg(unix)]
const WINGEOM_BURST_LINE_1: &str = r#"{"t":1,"sr":true,"front_pid":11,"disp":[800,600],"wins":[{"id":1,"pid":11,"app":"Fake","x":0,"y":0,"w":100,"h":100}]}"#;
#[cfg(unix)]
const WINGEOM_BURST_LINE_2: &str = r#"{"t":2,"sr":true,"front_pid":11,"disp":[800,600],"wins":[]}"#;
#[cfg(unix)]
const WINGEOM_BURST_LINE_3: &str = r#"{"t":3,"sr":true,"front_pid":11,"disp":[800,600],"wins":[]}"#;
#[cfg(unix)]
const WINGEOM_BURST_LINE_4: &str = r#"{"t":4,"sr":true,"front_pid":11,"disp":[800,600],"wins":[]}"#;

#[cfg(unix)]
const WINGEOM_BURST_SCRIPT: &str = "#!/bin/sh\n\
printf '%s\\n' '{\"t\":1,\"sr\":true,\"front_pid\":11,\"disp\":[800,600],\"wins\":[{\"id\":1,\"pid\":11,\"app\":\"Fake\",\"x\":0,\"y\":0,\"w\":100,\"h\":100}]}'\n\
printf '%s\\n' '{\"t\":2,\"sr\":true,\"front_pid\":11,\"disp\":[800,600],\"wins\":[]}'\n\
printf '%s\\n' 'not-json-ignored'\n\
printf '%s\\n' '{\"t\":3,\"sr\":true,\"front_pid\":11,\"disp\":[800,600],\"wins\":[]}'\n\
sleep 3\n\
printf '%s\\n' '{\"t\":4,\"sr\":true,\"front_pid\":11,\"disp\":[800,600],\"wins\":[]}'\n\
while :; do sleep 1; done\n";

#[cfg(unix)]
const WINGEOM_SLEEP_SCRIPT: &str = "#!/bin/sh\nwhile :; do sleep 1; done\n";

/// An overlayd lookalike: records the agent pid from its
/// environment beside itself, then idles (it polls files; the
/// sleep only keeps the process alive for the pidfile probes).
#[cfg(unix)]
const OVERLAY_SCRIPT: &str = "#!/bin/sh\n\
printf '%s' \"$REIMS_AGENT_PID\" > \"$(dirname \"$0\")/overlay-env.txt\"\n\
while :; do sleep 1; done\n";

#[tokio::test]
async fn frontmost_identity_posts_to_the_bridge() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);

    // No frontmost application reported: the sample is skipped.
    assert!(
        !agent.report_frontmost().await,
        "empty sample must not post"
    );
    assert_eq!(active_window(&fixture).await, None, "nothing posted yet");

    fake.set_frontmost(Some(FrontmostApp {
        bundle_id: String::from("com.apple.Terminal"),
        name: String::from("Terminal"),
        pid: 4321,
    }));
    assert!(agent.report_frontmost().await, "identity report posts");
    assert_eq!(
        active_window(&fixture).await.as_deref(),
        Some(r#"{"bundle":"com.apple.Terminal","name":"Terminal","pid":4321}"#),
        "identity object round-trips through the real bridge"
    );

    // A changed frontmost app posts the new identity object.
    fake.set_frontmost(Some(FrontmostApp {
        bundle_id: String::from("dev.warp.Warp-Stable"),
        name: String::from("Warp"),
        pid: 9999,
    }));
    assert!(agent.report_frontmost().await);
    assert_eq!(
        active_window(&fixture).await.as_deref(),
        Some(r#"{"bundle":"dev.warp.Warp-Stable","name":"Warp","pid":9999}"#)
    );
}

#[tokio::test]
async fn missing_helper_binaries_are_silent_noops() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let mut agent = agent(&fixture, &fake);

    agent.maybe_start_wingeom();
    agent.maybe_start_overlay();
    assert!(
        !fixture.state_dir.join("wingeom.pid").exists(),
        "no wingeom pidfile without the binary"
    );
    assert!(
        !fixture.state_dir.join("wingeom-reader.pid").exists(),
        "no reader pidfile without the binary"
    );
    assert!(
        !fixture.state_dir.join("overlayd.pid").exists(),
        "no overlayd pidfile without the binary"
    );
    assert!(
        fixture.state_dir.join("overlay.conf").exists(),
        "overlay.conf defaults are ensured before the binary gate, like the shell"
    );
    assert_eq!(agent.cleanup_children(), 0, "nothing to reap");
}

/// Runs the agent on a local task (the agent is deliberately
/// thread-bound — the macOS pasteboard backend serves the main
/// thread) and stops it through the shutdown handle after
/// `settle`, expecting the run loop to return promptly.
async fn run_until_shutdown(
    mut agent: Agent,
    handle: reims_guest_agent::ShutdownHandle,
    settle: Duration,
) {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async move {
            let task = tokio::task::spawn_local(async move {
                agent.run().await;
            });
            tokio::time::sleep(settle).await;
            handle.request();
            tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .expect("run loop stops on the shutdown handle")
                .expect("run task panicked");
        })
        .await;
}

#[tokio::test]
async fn shutdown_handle_stops_the_run_loop() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    let agent = agent(&fixture, &fake);

    let handle = agent.shutdown_handle();
    assert!(!handle.is_requested(), "not requested at construction");
    run_until_shutdown(agent, handle.clone(), Duration::from_millis(200)).await;
    assert!(handle.is_requested());
}

#[cfg(unix)]
#[tokio::test]
async fn wingeom_lifecycle_starts_once_and_restarts_after_kill() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    write_executable(&fixture.state_dir.join("wingeom"), WINGEOM_SLEEP_SCRIPT);
    let mut agent = agent(&fixture, &fake);

    agent.maybe_start_wingeom();
    let first_pid = pidfile_pid(&fixture.state_dir, "wingeom.pid").expect("wingeom pidfile");
    assert!(process_running(first_pid), "helper runs");
    assert_eq!(
        pidfile_pid(&fixture.state_dir, "wingeom-reader.pid"),
        Some(std::process::id()),
        "reader pidfile holds the agent pid (in-process reader thread)"
    );

    // A second starter pass — direct and through the tick's mount
    // cadence — is a no-op while the pair runs.
    agent.maybe_start_wingeom();
    agent.tick().await;
    assert_eq!(
        pidfile_pid(&fixture.state_dir, "wingeom.pid"),
        Some(first_pid),
        "no duplicate helper while the first runs"
    );

    // Killing the helper ends the pair; the next starter pass
    // reaps it and spawns a fresh generation.
    kill_process(first_pid);
    let restarted = wait_for(
        || {
            agent.maybe_start_wingeom();
            pidfile_pid(&fixture.state_dir, "wingeom.pid").is_some_and(|pid| pid != first_pid)
        },
        Duration::from_secs(10),
    )
    .await;
    assert!(restarted, "helper restarted after being killed");
    let second_pid = pidfile_pid(&fixture.state_dir, "wingeom.pid").expect("new pidfile");
    assert!(process_running(second_pid), "restarted helper runs");

    let names: Vec<String> = std::fs::read_dir(&fixture.state_dir)
        .expect("state dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let agent_pid = std::process::id();
    assert!(
        names
            .iter()
            .any(|name| name == &format!("wingeom.fifo-{agent_pid}-{agent_pid}-2")),
        "second-generation FIFO exists: {names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|name| name == &format!("wingeom.fifo-{agent_pid}-{agent_pid}-1")),
        "first-generation FIFO was swept at the restart: {names:?}"
    );

    assert_eq!(agent.cleanup_children(), 1, "one helper child reaped");
    assert!(!process_running(second_pid), "cleanup kills the helper");
}

#[cfg(unix)]
#[tokio::test]
async fn wingeom_reader_forwards_throttled_lines_to_the_bridge() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    write_executable(&fixture.state_dir.join("wingeom"), WINGEOM_BURST_SCRIPT);
    let mut agent = agent(&fixture, &fake);

    agent.maybe_start_wingeom();
    assert!(
        pidfile_pid(&fixture.state_dir, "wingeom.pid").is_some(),
        "helper started"
    );

    // The burst's first line is forwarded; the following lines
    // inside the same second are coalesced away by the throttle.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(body) = active_window(&fixture).await {
            assert_eq!(body, WINGEOM_BURST_LINE_1, "first burst line forwarded");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "first wingeom line never reached the bridge"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Inside the throttle window the bridge report must not move
    // to the second or third burst line.
    let quiet_until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < quiet_until {
        let body = active_window(&fixture).await.expect("report present");
        assert_ne!(body, WINGEOM_BURST_LINE_2, "second line must be throttled");
        assert_ne!(body, WINGEOM_BURST_LINE_3, "third line must be throttled");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The post-throttle line (printed after the script's 3 s sleep)
    // is forwarded.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if active_window(&fixture).await.as_deref() == Some(WINGEOM_BURST_LINE_4) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "post-throttle wingeom line never reached the bridge"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(agent.cleanup_children(), 1, "one helper child reaped");
}

#[cfg(unix)]
#[tokio::test]
async fn frontmost_identity_is_suppressed_while_wingeom_runs() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    fake.set_frontmost(Some(FrontmostApp {
        bundle_id: String::from("com.apple.Terminal"),
        name: String::from("Terminal"),
        pid: 4321,
    }));
    write_executable(&fixture.state_dir.join("wingeom"), WINGEOM_SLEEP_SCRIPT);
    let mut agent = agent(&fixture, &fake);

    agent.maybe_start_wingeom();
    let helper_pid = pidfile_pid(&fixture.state_dir, "wingeom.pid").expect("wingeom pidfile");
    assert!(
        !agent.report_frontmost().await,
        "identity report yields to the running helper"
    );
    assert_eq!(
        active_window(&fixture).await,
        None,
        "no identity post while wingeom runs"
    );

    kill_process(helper_pid);
    // SIGKILL delivery is asynchronous: keep probing until the
    // alive-check reaps the dying helper and the report goes out.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if agent.report_frontmost().await {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "identity report never resumed after the helper died"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        active_window(&fixture).await.as_deref(),
        Some(r#"{"bundle":"com.apple.Terminal","name":"Terminal","pid":4321}"#)
    );

    assert_eq!(
        agent.cleanup_children(),
        0,
        "helper already dead and reaped by the probe"
    );
    // The reader thread ended with the helper's EOF; a fresh start
    // is still possible for the next cadence.
    agent.maybe_start_wingeom();
    assert_eq!(agent.cleanup_children(), 1, "restarted helper cleaned up");
}

#[cfg(unix)]
#[tokio::test]
async fn overlay_supervision_spawns_once_with_the_agent_pid_env() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    write_executable(&fixture.state_dir.join("overlayd"), OVERLAY_SCRIPT);
    let mut agent = agent(&fixture, &fake);

    agent.maybe_start_overlay();
    let overlay_pid = pidfile_pid(&fixture.state_dir, "overlayd.pid").expect("overlayd pidfile");
    assert!(process_running(overlay_pid), "overlayd runs");
    // The marker is written by the helper process itself, so it
    // lands a moment after the spawn returns.
    let agent_pid = std::process::id().to_string();
    let marker_path = fixture.state_dir.join("overlay-env.txt");
    let env_seen = wait_for(
        || std::fs::read_to_string(&marker_path).is_ok_and(|contents| contents.trim() == agent_pid),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        env_seen,
        "REIMS_AGENT_PID carries the agent pid (marker: {:?})",
        std::fs::read_to_string(&marker_path)
    );

    agent.maybe_start_overlay();
    assert_eq!(
        pidfile_pid(&fixture.state_dir, "overlayd.pid"),
        Some(overlay_pid),
        "no duplicate overlayd while the first runs"
    );

    assert_eq!(agent.cleanup_children(), 1, "one overlay child reaped");
    assert!(!process_running(overlay_pid), "cleanup kills overlayd");
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_reaps_helpers_started_by_the_agent() {
    let fixture = fixture().await;
    let fake = Arc::new(FakePasteboard::new());
    write_executable(&fixture.state_dir.join("wingeom"), WINGEOM_SLEEP_SCRIPT);
    write_executable(&fixture.state_dir.join("overlayd"), OVERLAY_SCRIPT);
    let mut agent = agent(&fixture, &fake);

    agent.maybe_start_wingeom();
    agent.maybe_start_overlay();
    let wingeom_pid = pidfile_pid(&fixture.state_dir, "wingeom.pid").expect("wingeom pidfile");
    let overlay_pid = pidfile_pid(&fixture.state_dir, "overlayd.pid").expect("overlayd pidfile");
    let handle = agent.shutdown_handle();
    run_until_shutdown(agent, handle, Duration::from_millis(300)).await;

    assert!(
        !process_running(wingeom_pid),
        "wingeom reaped by shutdown cleanup"
    );
    assert!(
        !process_running(overlay_pid),
        "overlayd reaped by shutdown cleanup"
    );
}
