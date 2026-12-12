#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! Phase-2d share subsystems against the real `reims-guest-bridge`
//! (`serve_on` with an extra named folder): roots layout + symlink
//! flips, the mount tick over a fake [`MountBackend`] (no test ever
//! spawns a real `mount`/`mount_webdav`), the manifest-diff HTTP
//! sync (download, upload, delete propagation, host-wins conflict,
//! stable skip), flock contention, and the overlay
//! `share_mounted` bit following the fake mount's real state.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reims_guest_agent::{Agent, AgentConfig, FakePasteboard, MountBackend, try_acquire_file_lock};
use reims_guest_bridge::{BridgeConfig, BridgeError, SharedFolderMount, serve_on};
use tokio::net::TcpListener;

/// Scriptable mount backend: the test steers the mounted set, the
/// probe verdict and the `mount_webdav` outcome, and reads back the
/// recorded calls.
#[derive(Default)]
struct FakeMountState {
    mounted: BTreeSet<PathBuf>,
    probe_ok: bool,
    mount_succeeds: bool,
    calls: Vec<String>,
}

struct FakeMountBackend(Arc<Mutex<FakeMountState>>);

impl FakeMountBackend {
    fn new() -> (Self, Arc<Mutex<FakeMountState>>) {
        let state = Arc::new(Mutex::new(FakeMountState::default()));
        (Self(Arc::clone(&state)), state)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeMountState> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl MountBackend for FakeMountBackend {
    fn listing(&self) -> String {
        let state = self.lock();
        let mut listing = String::from("devfs on /dev (devfs)\n");
        for path in &state.mounted {
            listing.push_str(&format!("webdavfs on {} (webdav, nodev)\n", path.display()));
        }
        listing
    }

    fn probe_live(&self, node: &Path) -> bool {
        let mut state = self.lock();
        state.calls.push(format!("probe:{}", node.display()));
        state.probe_ok && state.mounted.contains(node)
    }

    fn mount_webdav(&self, root_id: &str, node: &Path) -> bool {
        let mut state = self.lock();
        state.calls.push(format!("mount_webdav:{root_id}"));
        if state.mount_succeeds {
            state.mounted.insert(node.to_path_buf());
        }
        state.mount_succeeds
    }

    fn unmount_force(&self, node: &Path) {
        let mut state = self.lock();
        state.calls.push(format!("umount:{}", node.display()));
        state.mounted.remove(node);
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    address: SocketAddr,
    state_dir: PathBuf,
    home_dir: PathBuf,
    share_dir: PathBuf,
    extra_dir: PathBuf,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let share_dir = root.path().join("bridge-share");
    let extra_dir = root.path().join("bridge-extra");
    let state_dir = root.path().join("state");
    std::fs::create_dir_all(&share_dir).expect("share dir");
    std::fs::create_dir_all(&extra_dir).expect("extra dir");
    std::fs::create_dir_all(&state_dir).expect("state dir");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let config = BridgeConfig::new(0, "secret", share_dir.clone()).with_folder(SharedFolderMount {
        id: String::from("extra"),
        dir: extra_dir.clone(),
        writable: true,
    });
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        home_dir: root.path().to_path_buf(),
        _root: root,
        address,
        state_dir,
        share_dir,
        extra_dir,
        server,
    }
}

fn agent(fixture: &Fixture, backend: Arc<dyn MountBackend>) -> Agent {
    let config = AgentConfig::loopback(fixture.address, "secret", fixture.state_dir.clone())
        .with_longpoll_wait_secs(0);
    Agent::new(config, Box::new(FakePasteboard::new())).with_mount_backend(backend)
}

fn fake_mount() -> (Arc<dyn MountBackend>, Arc<Mutex<FakeMountState>>) {
    let (backend, state) = FakeMountBackend::new();
    (Arc::new(backend), state)
}

fn sync_dir(fixture: &Fixture) -> PathBuf {
    fixture.state_dir.join("share-sync")
}

fn node_dir(fixture: &Fixture) -> PathBuf {
    fixture.state_dir.join("mount-node")
}

fn state_lines(fixture: &Fixture, id: &str) -> Vec<Vec<String>> {
    let path = fixture.state_dir.join(format!("sync-{id}.state"));
    let contents = std::fs::read_to_string(path).expect("sync state file");
    contents
        .lines()
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect()
}

fn lock_state(state: &Arc<Mutex<FakeMountState>>) -> std::sync::MutexGuard<'_, FakeMountState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[tokio::test]
async fn manifest_fetch_downloads_remote_files_and_records_tsv_state() {
    let fixture = fixture().await;
    std::fs::write(fixture.share_dir.join("from-host.txt"), b"host-bytes").expect("seed host file");
    std::fs::create_dir_all(fixture.share_dir.join("docs")).expect("docs dir");
    std::fs::write(fixture.share_dir.join("docs/note.txt"), b"nested").expect("seed nested");

    let (backend, _mount) = fake_mount();
    let agent = agent(&fixture, backend);
    assert!(agent.run_sync_worker_once().await, "sync lock acquired");

    assert_eq!(
        std::fs::read(sync_dir(&fixture).join("from-host.txt")).expect("downloaded file"),
        b"host-bytes"
    );
    assert_eq!(
        std::fs::read(sync_dir(&fixture).join("docs/note.txt")).expect("nested download"),
        b"nested"
    );
    // State TSV: b64rel, local mtime, local size, remote mtime,
    // remote size — five fields, sizes matching the payload.
    let lines = state_lines(&fixture, "share");
    assert_eq!(lines.len(), 2, "state lines: {lines:?}");
    for line in &lines {
        assert_eq!(line.len(), 5, "TSV fields: {line:?}");
        assert!(
            line[1].parse::<u64>().is_ok(),
            "local mtime numeric: {line:?}"
        );
        assert!(
            line[3].parse::<u64>().is_ok(),
            "remote mtime numeric: {line:?}"
        );
        assert_eq!(line[2], line[4], "local/remote sizes agree: {line:?}");
    }
    let uploaded_line = lines
        .iter()
        .find(|line| line[0] == reims_guest_bridge::base64_encode(b"from-host.txt"))
        .expect("from-host state line");
    assert_eq!(uploaded_line[2], "10");
    // Counters land in the sync-source file, like the shell worker.
    assert_eq!(agent.counter_sum("sync_downloaded"), 2);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("sync_downloaded.count.sync"))
            .expect("sync counter file"),
        "2"
    );

    // Stable skip: a second pass neither re-downloads nor
    // duplicates state lines or counters.
    assert!(agent.run_sync_worker_once().await);
    assert_eq!(agent.counter_sum("sync_downloaded"), 2);
    assert_eq!(state_lines(&fixture, "share").len(), 2);
}

#[tokio::test]
async fn upload_new_local_file_reaches_the_bridge_and_stabilises() {
    let fixture = fixture().await;
    let (backend, _mount) = fake_mount();
    let agent = agent(&fixture, backend);
    assert!(agent.run_sync_worker_once().await, "layout pass");

    std::fs::write(sync_dir(&fixture).join("new.txt"), b"local-bytes").expect("local new file");
    std::fs::create_dir_all(sync_dir(&fixture).join("sub")).expect("sub dir");
    std::fs::write(sync_dir(&fixture).join("sub/inner.txt"), b"inner").expect("local nested");

    assert!(agent.run_sync_worker_once().await, "upload pass");
    assert_eq!(
        std::fs::read(fixture.share_dir.join("new.txt")).expect("bridge got the upload"),
        b"local-bytes"
    );
    assert_eq!(
        std::fs::read(fixture.share_dir.join("sub/inner.txt")).expect("bridge got nested"),
        b"inner"
    );
    assert_eq!(agent.counter_sum("sync_uploaded"), 2);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("sync_uploaded.count.sync"))
            .expect("sync upload counter"),
        "2"
    );
    let lines = state_lines(&fixture, "share");
    assert_eq!(
        lines.len(),
        2,
        "stable PUTs append one line each: {lines:?}"
    );
    for line in &lines {
        assert_eq!(line.len(), 5);
        assert!(
            line[3].parse::<u64>().is_ok(),
            "post-PUT PROPFIND mtime recorded: {line:?}"
        );
    }

    // Stable-append: the next pass reads the recorded remote fields
    // as unchanged on both sides and appends nothing new.
    assert!(agent.run_sync_worker_once().await);
    assert_eq!(agent.counter_sum("sync_uploaded"), 2);
    assert_eq!(state_lines(&fixture, "share").len(), 2);
}

#[tokio::test]
async fn deletions_propagate_both_ways_when_the_other_side_is_unchanged() {
    let fixture = fixture().await;
    std::fs::write(fixture.share_dir.join("del.txt"), b"to-delete").expect("seed");
    let (backend, _mount) = fake_mount();
    let agent = agent(&fixture, backend);
    assert!(agent.run_sync_worker_once().await, "download pass");
    assert!(sync_dir(&fixture).join("del.txt").exists());

    // Local delete, remote unchanged: the remote copy is deleted.
    std::fs::remove_file(sync_dir(&fixture).join("del.txt")).expect("local delete");
    assert!(agent.run_sync_worker_once().await);
    assert!(
        !fixture.share_dir.join("del.txt").exists(),
        "local delete propagated to the bridge"
    );
    assert!(agent.counter_sum("sync_deleted") >= 1);
    let lines = state_lines(&fixture, "share");
    assert!(
        lines.is_empty(),
        "deleted entry leaves no state line: {lines:?}"
    );

    // Remote delete, local unchanged: the local copy is removed.
    std::fs::write(fixture.share_dir.join("del.txt"), b"to-delete").expect("re-seed");
    assert!(agent.run_sync_worker_once().await, "re-download pass");
    assert!(sync_dir(&fixture).join("del.txt").exists());
    std::fs::remove_file(fixture.share_dir.join("del.txt")).expect("remote delete");
    let deleted_before = agent.counter_sum("sync_deleted");
    assert!(agent.run_sync_worker_once().await);
    assert!(
        !sync_dir(&fixture).join("del.txt").exists(),
        "remote delete propagated locally"
    );
    assert!(agent.counter_sum("sync_deleted") > deleted_before);
}

#[tokio::test]
async fn both_sides_changed_is_a_host_wins_conflict() {
    let fixture = fixture().await;
    std::fs::write(fixture.share_dir.join("conf.txt"), b"remote-v1").expect("seed");
    let (backend, _mount) = fake_mount();
    let agent = agent(&fixture, backend);
    assert!(agent.run_sync_worker_once().await, "download pass");

    // Both sides move (different sizes, so no mtime-granularity
    // dependence): the host copy wins and the conflict counts.
    std::fs::write(sync_dir(&fixture).join("conf.txt"), b"local-edit-was-here")
        .expect("local edit");
    std::fs::write(fixture.share_dir.join("conf.txt"), b"remote-edit-wins!").expect("remote edit");
    assert!(agent.run_sync_worker_once().await);

    assert_eq!(
        std::fs::read(sync_dir(&fixture).join("conf.txt")).expect("local after conflict"),
        b"remote-edit-wins!"
    );
    assert_eq!(agent.counter_sum("sync_conflicts"), 1);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("sync_conflicts.count.sync"))
            .expect("conflict counter"),
        "1"
    );
}

#[tokio::test]
async fn named_folder_syncs_through_the_folders_list() {
    let fixture = fixture().await;
    std::fs::write(fixture.share_dir.join(".reims-folders"), "extra\n").expect("folders list");
    std::fs::write(fixture.extra_dir.join("extra.txt"), b"extra-bytes").expect("seed extra");

    let (backend, _mount) = fake_mount();
    let agent = agent(&fixture, backend);
    assert!(agent.run_sync_worker_once().await);

    let extra_sync = fixture.state_dir.join("share-sync-extra");
    assert_eq!(
        std::fs::read(extra_sync.join("extra.txt")).expect("named root download"),
        b"extra-bytes"
    );
    assert_eq!(state_lines(&fixture, "extra").len(), 1);
    // The canonical named link points at the sync backing dir.
    assert_eq!(
        std::fs::read_link(fixture.home_dir.join("ReimsShare-extra")).expect("named link"),
        extra_sync
    );
}

#[tokio::test]
async fn mount_webdav_success_flips_mode_and_symlink_and_attempt_gates_retry() {
    let fixture = fixture().await;
    let (backend, mount) = fake_mount();
    {
        let mut state = lock_state(&mount);
        state.mount_succeeds = true;
        state.probe_ok = true;
    }
    let agent = agent(&fixture, backend);

    assert!(agent.run_mount_tick_once().await, "mount lock acquired");
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("mount-mode-share")).expect("mode file"),
        "webdav",
        "mode persisted without newline"
    );
    assert_eq!(
        std::fs::read_link(fixture.home_dir.join("ReimsShare")).expect("canonical link"),
        node_dir(&fixture),
        "link flipped to the mount node"
    );
    assert!(
        lock_state(&mount)
            .calls
            .iter()
            .any(|call| call == "mount_webdav:share"),
        "mount_webdav spawned for the default root"
    );

    // The mount disappears and the bridge stays unreachable for
    // mounts: the 300 s attempt gate serves the sync dir instead
    // of re-spawning mount_webdav this tick.
    {
        let mut state = lock_state(&mount);
        state.mounted.clear();
        state.mount_succeeds = false;
    }
    assert!(agent.run_mount_tick_once().await);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("mount-mode-share")).expect("mode file"),
        "sync"
    );
    assert_eq!(
        std::fs::read_link(fixture.home_dir.join("ReimsShare")).expect("canonical link"),
        sync_dir(&fixture)
    );
    let mount_calls = lock_state(&mount)
        .calls
        .iter()
        .filter(|call| call.starts_with("mount_webdav"))
        .count();
    assert_eq!(mount_calls, 1, "retry gate suppresses the second attempt");
}

#[tokio::test]
async fn healthy_mount_flips_to_webdav_and_overlay_follows_wedge_to_sync() {
    let fixture = fixture().await;
    let (backend, mount) = fake_mount();
    {
        let mut state = lock_state(&mount);
        state.mounted.insert(node_dir(&fixture));
        state.probe_ok = true;
    }
    let agent = agent(&fixture, backend);

    assert!(agent.run_mount_tick_once().await);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("mount-mode-share")).expect("mode file"),
        "webdav"
    );
    agent.overlay_write_state();
    let overlay: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("overlay-state.json"))
            .expect("overlay state"),
    )
    .expect("overlay parses");
    assert_eq!(overlay["share_mounted"], 1, "fake listing shows the node");

    // Wedge the mount: first failed probe keeps webdav (one
    // strike), the second force-unmounts and flips to sync.
    lock_state(&mount).probe_ok = false;
    assert!(agent.run_mount_tick_once().await);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("mount-mode-share")).expect("mode file"),
        "webdav",
        "one strike tolerated"
    );
    assert!(agent.run_mount_tick_once().await);
    assert_eq!(
        std::fs::read_to_string(fixture.state_dir.join("mount-mode-share")).expect("mode file"),
        "sync",
        "two strikes flip to the sync dir"
    );
    assert!(
        lock_state(&mount)
            .calls
            .iter()
            .any(|call| call.starts_with("umount:")),
        "force-unmount ran"
    );
    agent.overlay_write_state();
    let overlay: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("overlay-state.json"))
            .expect("overlay state"),
    )
    .expect("overlay parses");
    assert_eq!(overlay["share_mounted"], 0, "unmounted by the fake");
}

#[tokio::test]
async fn flock_contention_makes_the_sync_worker_skip_silently() {
    let fixture = fixture().await;
    let (backend, _mount) = fake_mount();
    let agent = agent(&fixture, backend);
    assert!(agent.run_sync_worker_once().await, "layout pass");

    std::fs::write(sync_dir(&fixture).join("locked.txt"), b"held-back").expect("local file");
    let guard = try_acquire_file_lock(&fixture.state_dir.join("sync.lock"))
        .expect("test holds the sync lock");
    assert!(
        try_acquire_file_lock(&fixture.state_dir.join("sync.lock")).is_none(),
        "second acquire fails while held"
    );
    assert!(
        !agent.run_sync_worker_once().await,
        "contended worker reports the skip"
    );
    assert!(
        !fixture.share_dir.join("locked.txt").exists(),
        "nothing uploaded under contention"
    );
    assert!(
        fixture.state_dir.join("sync.lock").exists(),
        "lock file survives contention"
    );
    drop(guard);

    assert!(agent.run_sync_worker_once().await, "lock free again");
    assert_eq!(
        std::fs::read(fixture.share_dir.join("locked.txt")).expect("uploaded after release"),
        b"held-back"
    );
}

#[tokio::test]
async fn tick_cadences_spawn_the_mount_and_sync_workers() {
    let fixture = fixture().await;
    std::fs::write(fixture.share_dir.join("cadence.txt"), b"by-tick").expect("seed");
    let (backend, _mount) = fake_mount();
    let mut agent = agent(&fixture, backend);

    // Tick 1 spawns the mount tick, tick 5 the sync worker; both
    // are background tasks, so poll the observable outcome.
    for _ in 0..5 {
        agent.tick().await;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let downloaded = loop {
        if std::fs::read(sync_dir(&fixture).join("cadence.txt")).is_ok_and(|b| b == b"by-tick") {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(downloaded, "tick-5 sync worker downloaded cadence.txt");
    assert!(
        fixture.state_dir.join("mount-node").is_dir(),
        "tick-1 mount worker materialised the roots layout"
    );
}
