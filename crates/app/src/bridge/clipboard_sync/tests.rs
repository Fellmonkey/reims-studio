use super::{
    ClipboardWrite, FilesDelivery, GuestTypedClipboard, HostClipboard, HostTypedCapture,
    PlatformHostClipboard, absolutize_paths, capture_files_with_cap, capture_typed_clipboard_with,
    cleanup_clipboard_guest_at_start, cleanup_stale_payload_dirs, expected_files_fingerprint,
    guest_typed_clipboard, method_for_capture, post_typed_clipboard, typed_payload_json,
};
use crate::bridge::drag_out::DRAG_OUT_TEST_LOCK;
use reims_core::prelude::ClipboardPolicy;
use reims_guest_bridge::ClipboardMethod;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// CF_HDROP (and pasting generally) needs absolute staged paths:
/// relative ones (a relative portable root) would resolve against
/// Explorer's working directory instead of the staging dir.
#[test]
fn absolutize_paths_resolves_relative_against_cwd() {
    let cwd = std::env::current_dir().expect("cwd");
    let relative = PathBuf::from("clipboard-guest")
        .join("7")
        .join("..")
        .join("8")
        .join("отчёт.pdf");
    let out = absolutize_paths(std::slice::from_ref(&relative), &cwd);
    assert!(out[0].is_absolute(), "got {}", out[0].display());
    assert!(
        out[0].ends_with(Path::new("clipboard-guest").join("8").join("отчёт.pdf")),
        "got {}",
        out[0].display()
    );
    // Already-absolute paths pass through untouched.
    let absolute = cwd.join("already").join("f.txt");
    let out = absolutize_paths(std::slice::from_ref(&absolute), &cwd);
    assert_eq!(out, vec![absolute]);
}

/// The typed post body stamps the decided method (the bridge
/// carries it into the meta the guest overlay renders): a host
/// drop posts `drag`, a clipboard capture posts `copy`, and the
/// echo fingerprint is the same either way.
#[test]
fn typed_payload_json_stamps_the_method() {
    let capture = HostTypedCapture::Files {
        sequence: 3,
        entries: vec![(String::from("a.txt"), b"hello".to_vec())],
    };
    let (drag_body, drag_fp) =
        typed_payload_json(&capture, ClipboardMethod::Drag).expect("files payload");
    assert_eq!(drag_body["method"], "drag");
    assert_eq!(drag_body["kind"], "files");
    let (copy_body, copy_fp) =
        typed_payload_json(&capture, ClipboardMethod::Copy).expect("files payload");
    assert_eq!(copy_body["method"], "copy");
    assert_eq!(drag_fp, copy_fp);
    assert_eq!(drag_fp, "a.txt:5");

    let image = HostTypedCapture::Image {
        sequence: 4,
        png: vec![9_u8; 12],
    };
    let (image_body, _) = typed_payload_json(&image, ClipboardMethod::Drag).expect("image payload");
    assert_eq!(image_body["method"], "drag");

    assert!(typed_payload_json(&HostTypedCapture::Unchanged(9), ClipboardMethod::Drag).is_none());
}

/// The capture-side method decision: a capture whose fingerprint
/// matches the armed frontmost send posts with that send's method; a
/// capture that races the write answer falls back to the in-flight
/// write's method; anything else is a plain clipboard capture (`copy`).
#[test]
fn method_for_capture_follows_the_armed_send_and_defaults_to_copy() {
    let files = HostTypedCapture::Files {
        sequence: 3,
        entries: vec![(String::from("a.txt"), b"hello".to_vec())],
    };
    let pending =
        |fingerprint: &str, method: ClipboardMethod| crate::state::PendingFrontmostPaste {
            files: vec![PathBuf::from("a.txt")],
            expected_fingerprint: fingerprint.to_owned(),
            started_at: std::time::Instant::now(),
            published_at: None,
            sending: false,
            method,
        };
    let drop_pending = pending("a.txt:5", ClipboardMethod::Drag);
    assert_eq!(
        method_for_capture(&files, Some(&drop_pending), None),
        ClipboardMethod::Drag,
        "the drop kick's own payload posts as drag"
    );
    let copy_pending = pending("a.txt:5", ClipboardMethod::Copy);
    assert_eq!(
        method_for_capture(&files, Some(&copy_pending), None),
        ClipboardMethod::Copy,
    );
    let other_pending = pending("other.txt:9", ClipboardMethod::Drag);
    assert_eq!(
        method_for_capture(&files, Some(&other_pending), None),
        ClipboardMethod::Copy,
        "a different capture is a plain copy even while a drop is armed"
    );
    assert_eq!(
        method_for_capture(&files, None, Some(ClipboardMethod::Drag)),
        ClipboardMethod::Drag,
        "the write-in-flight fallback covers the answer race"
    );
    assert_eq!(
        method_for_capture(&files, None, None),
        ClipboardMethod::Copy,
    );
    assert_eq!(
        method_for_capture(&HostTypedCapture::Unchanged(3), Some(&drop_pending), None),
        ClipboardMethod::Copy,
        "an unchanged round posts nothing and decides copy"
    );
}

/// The host capture and its fingerprint prediction enforce the
/// policy files cap passed in, not the historical bridge default:
/// a lowered cap spends over-cap files (no retryable failure), a
/// cumulative cap keeps only the files that fit in list order, and
/// a raised cap admits a file the default cap would have spent.
#[test]
fn capture_files_and_expected_fingerprint_follow_the_policy_cap() {
    let directory = tempfile::tempdir().expect("temp dir");
    let a = directory.path().join("a.txt");
    let b = directory.path().join("b.txt");
    std::fs::write(&a, b"12345").expect("a.txt");
    std::fs::write(&b, b"12345").expect("b.txt");
    let paths = vec![a, b];

    // Lowered below each file: both spent, nothing captured.
    let (entries, any_read_failure) = capture_files_with_cap(&paths, 4);
    assert!(entries.is_empty(), "over-cap files are spent: {entries:?}");
    assert!(!any_read_failure, "a spent skip is not retryable");
    assert_eq!(expected_files_fingerprint(&paths, 4), "");

    // Cumulative cap: only the first file fits.
    let (entries, _) = capture_files_with_cap(&paths, 9);
    assert_eq!(entries, vec![(String::from("a.txt"), b"12345".to_vec())]);
    assert_eq!(expected_files_fingerprint(&paths, 9), "a.txt:5");

    // Raised past the old default admits a sparse over-default
    // file to the fingerprint (metadata only — no 128 MiB read):
    // at the default cap the same file is spent.
    let default_cap = reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64;
    let big = directory.path().join("big.bin");
    let file = std::fs::File::create(&big).expect("big.bin");
    file.set_len(default_cap + 1).expect("sparse length");
    drop(file);
    assert_eq!(
        expected_files_fingerprint(std::slice::from_ref(&big), default_cap),
        ""
    );
    assert_eq!(
        expected_files_fingerprint(&[big], default_cap + 1),
        format!("big.bin:{}", default_cap + 1)
    );
}

/// The typed capture's busy-versus-absent table: an unavailable clipboard
/// keeps the previous sequence so the next tick retries, while an absent
/// format settles at the new sequence.
#[test]
fn typed_capture_keeps_the_old_sequence_when_busy_and_commits_absent_formats() {
    use reims_platform::ClipboardRead;

    let policy = ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    };
    let last = 4;
    let run = |files: ClipboardRead<Vec<PathBuf>>, image: ClipboardRead<Vec<u8>>| {
        capture_typed_clipboard_with(
            last,
            &policy,
            || 10,
            move || files.clone(),
            move || image.clone(),
        )
    };
    assert_eq!(
        run(ClipboardRead::Absent, ClipboardRead::Absent),
        HostTypedCapture::Unchanged(10),
        "both formats absent: the new sequence is settled"
    );
    assert_eq!(
        run(ClipboardRead::Unavailable, ClipboardRead::Absent),
        HostTypedCapture::Unchanged(last),
        "a busy files read keeps the old sequence for a retry"
    );
    assert_eq!(
        run(ClipboardRead::Absent, ClipboardRead::Unavailable),
        HostTypedCapture::Unchanged(last),
        "a busy image read keeps the old sequence for a retry"
    );
    assert_eq!(
        run(ClipboardRead::Absent, ClipboardRead::Present(vec![1, 2, 3])),
        HostTypedCapture::Image {
            sequence: 10,
            png: vec![1, 2, 3],
        }
    );
}

/// Builds `clipboard-guest/` with payload dirs `ids` (each holding one
/// file, created in ascending order so mtimes and ids agree on the
/// freshest-first order) plus one non-numeric dir and one numeric
/// regular file that the cleanup must never touch.
fn staging_fixture(ids: &[u64]) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().expect("temp dir");
    let parent = directory.path().join("clipboard-guest");
    for id in ids {
        let dir = parent.join(id.to_string());
        std::fs::create_dir_all(&dir).expect("payload dir");
        std::fs::write(dir.join("file.txt"), b"payload").expect("payload file");
    }
    std::fs::create_dir_all(parent.join("keepme")).expect("non-numeric dir");
    std::fs::write(parent.join("9"), b"not a dir").expect("numeric file");
    (directory, parent)
}

#[test]
fn stale_cleanup_keeps_current_and_freshest_other_only() {
    let (_directory, parent) = staging_fixture(&[1, 2, 3]);

    // Staging payload 2 (the middle id): the freshest other dir (3)
    // survives alongside it; the older dir (1) is removed. Anything
    // that is not a numeric payload dir is left alone.
    cleanup_stale_payload_dirs(&parent, 2);
    assert!(parent.join("2").is_dir(), "current payload kept");
    assert!(parent.join("3").is_dir(), "freshest previous kept");
    assert!(!parent.join("1").exists(), "older payload removed");
    assert!(parent.join("keepme").is_dir(), "non-numeric dir untouched");
    assert!(parent.join("9").is_file(), "numeric regular file untouched");

    // Staging the newest payload next keeps it and the previous one.
    cleanup_stale_payload_dirs(&parent, 3);
    assert!(parent.join("3").is_dir());
    assert!(parent.join("2").is_dir(), "previous payload kept");
}

#[test]
fn start_cleanup_keeps_only_the_freshest_payload_dir() {
    let (_directory, parent) = staging_fixture(&[1, 2, 3]);
    // A missing parent (fresh install) is not an error.
    cleanup_clipboard_guest_at_start(&parent.join("missing"));

    cleanup_clipboard_guest_at_start(&parent);
    assert!(parent.join("3").is_dir(), "freshest delivery kept");
    assert!(!parent.join("2").exists(), "older payload removed");
    assert!(!parent.join("1").exists(), "older payload removed");
    assert!(parent.join("keepme").is_dir(), "non-numeric dir untouched");
    assert!(parent.join("9").is_file(), "numeric regular file untouched");
}

#[cfg(unix)]
#[test]
fn stale_cleanup_skips_symlinked_payload_dirs() {
    let directory = tempfile::tempdir().expect("temp dir");
    let parent = directory.path().join("clipboard-guest");
    let outside = directory.path().join("outside");
    std::fs::create_dir_all(outside.join("4")).expect("outside payload dir");
    std::fs::create_dir_all(&parent).expect("parent");
    std::fs::create_dir_all(parent.join("5")).expect("current payload dir");
    std::os::unix::fs::symlink(outside.join("4"), parent.join("4")).expect("symlink");

    cleanup_stale_payload_dirs(&parent, 5);
    assert!(
        outside.join("4").is_dir(),
        "a symlinked payload dir is never followed or removed"
    );
    assert!(
        std::fs::symlink_metadata(parent.join("4"))
            .expect("link metadata")
            .file_type()
            .is_symlink(),
        "the symlink itself is left alone"
    );
}

/// The consumption contract: a payload is consumed only for a settled
/// write. A backend that exists but failed must stay unconsumed for a
/// retry.
#[test]
fn clipboard_write_classification_only_settles_applied_or_unsupported() {
    use super::{ClipboardWrite, classify_clipboard_write};

    let table = [
        (true, true, ClipboardWrite::Applied),
        (true, false, ClipboardWrite::Applied),
        (false, true, ClipboardWrite::Failed),
        (false, false, ClipboardWrite::Unsupported),
    ];
    for (applied, supported, expected) in table {
        let write = classify_clipboard_write(applied, supported);
        assert_eq!(write, expected, "applied={applied} supported={supported}");
        assert_eq!(
            write.is_settled(),
            matches!(
                expected,
                ClipboardWrite::Applied | ClipboardWrite::Unsupported
            ),
            "only applied/unsupported may be consumed: {write:?}"
        );
    }
}

/// One OS clipboard write the fake host saw.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RecordedWrite {
    Files { paths: Vec<PathBuf> },
    Png { png: Vec<u8> },
}

/// Records every write and answers with settable capability/outcome,
/// so the apply outcome table drives each row without a real clipboard.
struct FakeHostClipboard {
    supported: AtomicBool,
    applied: AtomicBool,
    writes: Mutex<Vec<RecordedWrite>>,
}

impl FakeHostClipboard {
    fn new(supported: bool, applied: bool) -> Self {
        Self {
            supported: AtomicBool::new(supported),
            applied: AtomicBool::new(applied),
            writes: Mutex::new(Vec::new()),
        }
    }

    fn set_supported(&self, supported: bool) {
        self.supported.store(supported, Ordering::Relaxed);
    }

    fn set_applied(&self, applied: bool) {
        self.applied.store(applied, Ordering::Relaxed);
    }

    fn writes(&self) -> Vec<RecordedWrite> {
        self.writes.lock().expect("writes lock").clone()
    }
}

impl HostClipboard for FakeHostClipboard {
    fn supports(&self) -> bool {
        self.supported.load(Ordering::Relaxed)
    }

    fn write_files(&self, paths: &[PathBuf]) -> bool {
        self.writes
            .lock()
            .expect("writes lock")
            .push(RecordedWrite::Files {
                paths: paths.to_vec(),
            });
        self.applied.load(Ordering::Relaxed)
    }

    fn write_png(&self, png: &[u8]) -> bool {
        self.writes
            .lock()
            .expect("writes lock")
            .push(RecordedWrite::Png { png: png.to_vec() });
        self.applied.load(Ordering::Relaxed)
    }
}

/// Bearer token the in-process bridge serves with.
const BRIDGE_TOKEN: &str = "clipboard-sync-test-token";

/// The policy every row runs under: text plus files and images, both
/// directions, so the files payload is not gated as forbidden.
fn files_policy() -> ClipboardPolicy {
    ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    }
}

/// One in-process guest bridge on an ephemeral loopback port serving
/// `root/share`; the caller aborts it.
async fn spawn_bridge(
    root: &Path,
) -> (
    u16,
    tokio::task::JoinHandle<Result<(), reims_guest_bridge::BridgeError>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let config = reims_guest_bridge::BridgeConfig::new(port, BRIDGE_TOKEN, root.join("share"))
        .with_clipboard_policy(files_policy());
    (
        port,
        tokio::spawn(reims_guest_bridge::serve_on(listener, config)),
    )
}

/// One authenticated bridge GET, answered as text.
async fn bridge_get(port: u16, path: &'static str) -> String {
    tokio::task::spawn_blocking(move || {
        let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
        let mut response = agent
            .get(&format!("http://127.0.0.1:{port}{path}"))
            .header("Authorization", format!("Bearer {BRIDGE_TOKEN}"))
            .call()
            .expect("bridge get");
        response.body_mut().read_to_string().expect("bridge body")
    })
    .await
    .expect("get task")
}

/// One longpoll with `wait=0`: `Ok(id)` when a payload after `since` is
/// offered, `Err(304)` when there is nothing new.
async fn bridge_poll_id(port: u16, since: u64) -> Result<u64, u16> {
    tokio::task::spawn_blocking(move || {
        let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
        let url = format!("http://127.0.0.1:{port}/clipboard.json?since={since}&wait=0");
        match agent
            .get(&url)
            .header("Authorization", format!("Bearer {BRIDGE_TOKEN}"))
            .call()
        {
            Ok(mut response) => {
                // ureq 3 hands a 304 back as an empty response, but the
                // clipboard worker also matches it as a status error;
                // both are "nothing new" here.
                if response.status().as_u16() == 304 {
                    return Err(304);
                }
                let body = response.body_mut().read_to_string().expect("poll body");
                let meta: reims_guest_bridge::ClipboardMeta =
                    serde_json::from_str(&body).expect("poll meta");
                Ok(meta.id)
            }
            Err(ureq::Error::StatusCode(status)) => Err(status),
            Err(error) => panic!("unexpected poll failure: {error}"),
        }
    })
    .await
    .expect("poll task")
}

/// Seeds one files payload through the same post the host capture loop
/// uses, and returns the bridge's id for it.
async fn seed_files_payload(port: u16) -> u64 {
    tokio::task::spawn_blocking(move || {
        let capture = HostTypedCapture::Files {
            sequence: 1,
            entries: vec![(String::from("notes.txt"), b"hello".to_vec())],
        };
        post_typed_clipboard(
            port,
            BRIDGE_TOKEN,
            &capture,
            ClipboardMethod::Copy,
            0,
            crate::i18n::Locale::ENGLISH,
        )
    })
    .await
    .expect("post task")
    .expect("files post");
    let meta: reims_guest_bridge::ClipboardMeta =
        serde_json::from_str(&bridge_get(port, "/clipboard.json").await).expect("meta json");
    meta.id
}

/// The PNG the image test seeds: a real signature (the bridge validates
/// it) followed by arbitrary bytes.
const IMAGE_PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-image-bytes";

/// Seeds one image payload through the same post the host capture loop
/// uses, and returns the bridge's id for it.
async fn seed_image_payload(port: u16) -> u64 {
    tokio::task::spawn_blocking(move || {
        let capture = HostTypedCapture::Image {
            sequence: 1,
            png: IMAGE_PNG.to_vec(),
        };
        post_typed_clipboard(
            port,
            BRIDGE_TOKEN,
            &capture,
            ClipboardMethod::Copy,
            0,
            crate::i18n::Locale::ENGLISH,
        )
    })
    .await
    .expect("post task")
    .expect("image post");
    let meta: reims_guest_bridge::ClipboardMeta =
        serde_json::from_str(&bridge_get(port, "/clipboard.json").await).expect("meta json");
    meta.id
}

/// The guest-to-host longpoll with `host` and the host's last posted
/// payload fingerprint, exactly as the clipboard task runs it.
async fn poll_guest_with_fingerprint(
    root: &Path,
    port: u16,
    since: u64,
    host: Arc<FakeHostClipboard>,
    posted_fingerprint: &str,
) -> GuestTypedClipboard {
    let root = root.to_path_buf();
    let posted = posted_fingerprint.to_owned();
    tokio::task::spawn_blocking(move || {
        guest_typed_clipboard(
            port,
            BRIDGE_TOKEN,
            &root,
            &|| None,
            &posted,
            since,
            &files_policy(),
            &*host,
        )
    })
    .await
    .expect("guest poll task")
    .expect("guest poll")
}

/// [`poll_guest_with_fingerprint`] with nothing posted by the host.
async fn poll_guest(
    root: &Path,
    port: u16,
    since: u64,
    host: Arc<FakeHostClipboard>,
) -> GuestTypedClipboard {
    poll_guest_with_fingerprint(root, port, since, host, "").await
}

/// A direct guest-drag hand-off (no manifest watcher, e.g. an older agent)
/// stages its files inside the engine's drag-out directory and marks them
/// ready for the engine at once.
#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "serializes the two drag-out tests that share the process-wide generation counter while this async bridge test runs"
)]
async fn guest_drag_payload_is_staged_inside_the_engine_exchange_directory() {
    let _guard = DRAG_OUT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, server) = spawn_bridge(directory.path()).await;
    tokio::task::spawn_blocking(move || {
        let capture = HostTypedCapture::Files {
            sequence: 1,
            entries: vec![(String::from("notes.txt"), b"hello".to_vec())],
        };
        post_typed_clipboard(
            port,
            BRIDGE_TOKEN,
            &capture,
            ClipboardMethod::Drag,
            0,
            crate::i18n::Locale::ENGLISH,
        )
    })
    .await
    .expect("post task")
    .expect("drag post");
    let meta: reims_guest_bridge::ClipboardMeta =
        serde_json::from_str(&bridge_get(port, "/clipboard.json").await).expect("meta json");
    let host = Arc::new(FakeHostClipboard::new(true, true));
    let outcome = poll_guest(directory.path(), port, 0, host).await;
    let GuestTypedClipboard::Files {
        id: polled,
        dir,
        delivery,
    } = outcome
    else {
        panic!("a drag files payload must come back as files: {outcome:?}");
    };
    assert_eq!(polled, meta.id);
    let FilesDelivery::Drag { files } = delivery else {
        panic!("a drag payload must keep its drag delivery");
    };
    let exchange = crate::vm::drag_out_dir(
        directory.path(),
        &crate::vm::active_vm_name(directory.path()),
    );
    assert!(
        dir.starts_with(&exchange),
        "staged dir {} is outside {}",
        dir.display(),
        exchange.display()
    );
    assert_eq!(files.len(), 1);
    assert!(
        files[0].starts_with(&exchange),
        "staged file {} is outside {}",
        files[0].display(),
        exchange.display()
    );
    assert_eq!(std::fs::read(&files[0]).expect("staged bytes"), b"hello");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !exchange.join("ready").is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "the drag hand-off did not write ready"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let request = std::fs::read_to_string(exchange.join("request")).expect("request");
    let ready = std::fs::read_to_string(exchange.join("ready")).expect("ready");
    let generation = request.lines().next().expect("generation line");
    assert!(generation.starts_with("gen="), "{request}");
    assert_eq!(ready, format!("{generation}\n"));
    let expected_path = files[0].display().to_string();
    assert_eq!(request.lines().nth(1), Some(expected_path.as_str()));
    let tmp = exchange.join("result.test");
    std::fs::write(&tmp, format!("{generation}\ndropped\n")).expect("result tmp");
    std::fs::rename(tmp, exchange.join("result")).expect("result rename");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while dir.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the staged drag payload was not cleaned up"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    server.abort();
}

/// The files apply outcome table over the host's (supported, applied)
/// answer: the answer decides the `ClipboardWrite`, every row writes
/// through the seam, and only a settled write advances the caller's
/// poll position (a failed one stays offered so the next poll retries it).
#[tokio::test]
async fn guest_files_apply_outcome_table() {
    let table = [
        (true, true, ClipboardWrite::Applied),
        (true, false, ClipboardWrite::Failed),
        (false, false, ClipboardWrite::Unsupported),
        (false, true, ClipboardWrite::Applied),
    ];
    for (supported, applied, expected) in table {
        let directory = tempfile::tempdir().expect("temp dir");
        let (port, server) = spawn_bridge(directory.path()).await;
        let id = seed_files_payload(port).await;
        let host = Arc::new(FakeHostClipboard::new(false, false));
        host.set_supported(supported);
        host.set_applied(applied);

        let outcome = poll_guest(directory.path(), port, 0, host.clone()).await;
        let GuestTypedClipboard::Files {
            id: polled,
            dir,
            delivery,
        } = outcome.clone()
        else {
            panic!("a files payload must come back as files: {outcome:?}");
        };
        let FilesDelivery::Clipboard(write) = delivery else {
            panic!("no folder target: the delivery is the clipboard write");
        };
        assert_eq!(polled, id);
        assert_eq!(write, expected, "supported={supported} applied={applied}");
        assert_eq!(
            host.writes(),
            vec![RecordedWrite::Files {
                paths: vec![dir.join("notes.txt")],
            }],
            "the seam write ran: supported={supported} applied={applied}"
        );

        // The poll position is the caller's, not the bridge's: the update
        // handler advances it only for a settled write and leaves it for a
        // retry on a failure.
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.form.clipboard = files_policy();
        let _ = crate::update(
            &mut studio,
            crate::Message::GuestTypedClipboard(Ok(outcome)),
        );
        let advanced = if expected.is_settled() { polled } else { 0 };
        assert_eq!(
            studio.bridge.clipboard_guest_since, advanced,
            "cursor after {expected:?}: supported={supported} applied={applied}"
        );
        if expected.is_settled() {
            assert_eq!(
                bridge_poll_id(port, polled).await,
                Err(304),
                "a consumed id is not re-offered at its own position"
            );
        } else {
            assert_eq!(
                bridge_poll_id(port, 0).await,
                Ok(id),
                "a failed write stays offered for a retry"
            );
        }
        server.abort();
    }
}

/// A failed host write keeps the cursor where it was, so the next poll
/// retries the payload; a later successful write advances it. If
/// `is_settled` ever accepted `Failed`, the failed outcome would consume
/// the payload and the retry would see nothing.
#[tokio::test]
async fn a_failed_host_write_keeps_the_payload_for_retry() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, server) = spawn_bridge(directory.path()).await;
    let id = seed_files_payload(port).await;
    let host = Arc::new(FakeHostClipboard::new(true, false));
    let mut studio = crate::test_support::boot_with_root(directory.path());
    studio.form.clipboard = files_policy();

    let first = poll_guest(directory.path(), port, 0, host.clone()).await;
    let GuestTypedClipboard::Files { dir, delivery, .. } = first.clone() else {
        panic!("a files payload must come back as files: {first:?}");
    };
    let FilesDelivery::Clipboard(write) = delivery else {
        panic!("no folder target: the delivery is the clipboard write");
    };
    assert_eq!(write, ClipboardWrite::Failed);
    assert!(!write.is_settled(), "a failed write is not settled");
    assert_eq!(
        host.writes(),
        vec![RecordedWrite::Files {
            paths: vec![dir.join("notes.txt")],
        }],
        "the failed write was attempted"
    );
    let _ = crate::update(&mut studio, crate::Message::GuestTypedClipboard(Ok(first)));
    assert_eq!(
        studio.bridge.clipboard_applied_id, 0,
        "a failed write must not advance the applied id"
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 0,
        "the cursor stays so the next poll retries the payload"
    );

    // The retry: the same `since` still gets the same payload offered,
    // and the second attempt writes again.
    let second = poll_guest(
        directory.path(),
        port,
        studio.bridge.clipboard_guest_since,
        host.clone(),
    )
    .await;
    let GuestTypedClipboard::Files { id: second_id, .. } = second else {
        panic!("the retry must offer the same files payload: {second:?}");
    };
    assert_eq!(second_id, id, "the unconsumed payload is retried");
    assert_eq!(host.writes().len(), 2, "the retry writes again");

    // The backend recovers: the write lands and the cursor advances.
    host.set_applied(true);
    let third = poll_guest(directory.path(), port, 0, host.clone()).await;
    let GuestTypedClipboard::Files { delivery, .. } = third.clone() else {
        panic!("the third poll must offer the files payload: {third:?}");
    };
    let FilesDelivery::Clipboard(write) = delivery else {
        panic!("no folder target: the delivery is the clipboard write");
    };
    assert_eq!(write, ClipboardWrite::Applied);
    assert_eq!(
        bridge_poll_id(port, id).await,
        Err(304),
        "a consumed id is not re-offered at its own position"
    );
    let _ = crate::update(&mut studio, crate::Message::GuestTypedClipboard(Ok(third)));
    assert_eq!(
        studio.bridge.clipboard_applied_id, id,
        "an applied write advances the applied id"
    );
    assert_eq!(studio.bridge.clipboard_guest_since, id);
    server.abort();
}

/// The meta read cap must cover a text payload at the policy limit
/// even after JSON escaping (six bytes per control character on the
/// wire), at the default cap and at the largest accepted cap alike —
/// ureq's own 10 MiB default covers neither the raised-cap text nor
/// the files/image bodies the meta read is sized alongside.
#[test]
fn meta_body_limit_covers_the_policy_text_cap_after_escaping() {
    use super::meta_body_limit;

    let default = ClipboardPolicy::default();
    assert_eq!(
        meta_body_limit(&default),
        default.limits.max_text_bytes * 6 + reims_guest_bridge::MAX_BODY_BYTES as u64
    );
    let mut raised = default;
    raised.limits.max_text_bytes = 16 * 1024 * 1024;
    assert!(
        meta_body_limit(&raised) > 10 * 1024 * 1024,
        "a raised text cap must not fall back under ureq's default"
    );
    assert_eq!(
        meta_body_limit(&raised),
        16 * 1024 * 1024 * 6 + reims_guest_bridge::MAX_BODY_BYTES as u64
    );
}

/// Image echo identity is content-based: a different PNG of the same
/// length as the host's last post is a real guest payload (applied),
/// while the identical PNG is suppressed as echo without a second write.
#[tokio::test]
async fn same_size_different_image_is_not_an_echo() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, server) = spawn_bridge(directory.path()).await;
    let id = seed_image_payload(port).await;
    let host = Arc::new(FakeHostClipboard::new(true, true));

    // The host last posted a different image that happens to have the
    // same byte length.
    let mut other = IMAGE_PNG.to_vec();
    other[IMAGE_PNG.len() - 1] ^= 0xFF;
    assert_eq!(other.len(), IMAGE_PNG.len());
    let outcome = poll_guest_with_fingerprint(
        directory.path(),
        port,
        0,
        host.clone(),
        &super::image_fingerprint(&other),
    )
    .await;
    let GuestTypedClipboard::Image {
        id: polled, write, ..
    } = outcome
    else {
        panic!("an image payload must come back as an image: {outcome:?}");
    };
    assert_eq!(polled, id);
    assert_eq!(
        write,
        ClipboardWrite::Applied,
        "a same-size different image is not the host's echo"
    );
    assert_eq!(host.writes().len(), 1, "the image was written once");

    // The identical image is the echo: suppressed, no write.
    let outcome = poll_guest_with_fingerprint(
        directory.path(),
        port,
        0,
        host.clone(),
        &super::image_fingerprint(IMAGE_PNG),
    )
    .await;
    assert_eq!(
        outcome,
        GuestTypedClipboard::Unchanged { id },
        "the identical image is suppressed as echo"
    );
    assert_eq!(host.writes().len(), 1, "the echo is never written again");
    server.abort();
}

/// The image mirror of the files retry test: a failed PNG write is recorded
/// through the seam, leaves the cursors unchanged, is retried by the next
/// poll, and a recovered write advances them.
#[tokio::test]
async fn a_failed_host_write_keeps_the_image_for_retry() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, server) = spawn_bridge(directory.path()).await;
    let id = seed_image_payload(port).await;
    let host = Arc::new(FakeHostClipboard::new(true, false));
    let mut studio = crate::test_support::boot_with_root(directory.path());
    studio.form.clipboard = files_policy();

    let first = poll_guest(directory.path(), port, 0, host.clone()).await;
    let GuestTypedClipboard::Image { write, .. } = first.clone() else {
        panic!("an image payload must come back as an image: {first:?}");
    };
    assert_eq!(write, ClipboardWrite::Failed);
    assert!(!write.is_settled(), "a failed write is not settled");
    assert_eq!(
        host.writes(),
        vec![RecordedWrite::Png {
            png: IMAGE_PNG.to_vec(),
        }],
        "the failed PNG write was attempted"
    );
    let _ = crate::update(&mut studio, crate::Message::GuestTypedClipboard(Ok(first)));
    assert_eq!(
        studio.bridge.clipboard_applied_id, 0,
        "a failed write must not advance the applied id"
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 0,
        "the cursor stays so the next poll retries the image"
    );

    // The retry: the same `since` still gets the same payload offered,
    // and the second attempt writes again.
    let second = poll_guest(
        directory.path(),
        port,
        studio.bridge.clipboard_guest_since,
        host.clone(),
    )
    .await;
    let GuestTypedClipboard::Image { id: second_id, .. } = second else {
        panic!("the retry must offer the same image payload: {second:?}");
    };
    assert_eq!(second_id, id, "the unconsumed image is retried");
    assert_eq!(host.writes().len(), 2, "the retry writes again");

    // The backend recovers: the write lands and the cursor advances.
    host.set_applied(true);
    let third = poll_guest(directory.path(), port, 0, host.clone()).await;
    let GuestTypedClipboard::Image { write, .. } = third.clone() else {
        panic!("the third poll must offer the image payload: {third:?}");
    };
    assert_eq!(write, ClipboardWrite::Applied);
    assert_eq!(
        bridge_poll_id(port, id).await,
        Err(304),
        "a consumed id is not re-offered at its own position"
    );
    let _ = crate::update(&mut studio, crate::Message::GuestTypedClipboard(Ok(third)));
    assert_eq!(
        studio.bridge.clipboard_applied_id, id,
        "an applied write advances the applied id"
    );
    assert_eq!(studio.bridge.clipboard_guest_since, id);
    server.abort();
}

/// A payload the bridge returns after a change observed during the wait
/// must be delivered even when a bridge restart made its id collide with
/// the stale `since` cursor (200 + changed_during_wait): the worker has no
/// `id == since` guard for text anymore.
#[tokio::test]
async fn a_changed_during_wait_text_payload_is_delivered_at_a_colliding_since() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, server) = spawn_bridge(directory.path()).await;
    let root = directory.path().to_path_buf();
    let poll = tokio::spawn(async move {
        tokio::task::spawn_blocking(move || {
            guest_typed_clipboard(
                port,
                BRIDGE_TOKEN,
                &root,
                &|| None,
                "",
                1,
                &files_policy(),
                &PlatformHostClipboard,
            )
        })
        .await
        .expect("poll task")
        .expect("guest poll")
    });
    // Let the longpoll subscribe before the guest's text lands as id 1.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    tokio::task::spawn_blocking(move || {
        crate::http::loopback_agent(std::time::Duration::from_secs(2))
            .post(&format!("http://127.0.0.1:{port}/clipboard"))
            .header("Authorization", format!("Bearer {BRIDGE_TOKEN}"))
            .send("late guest text")
            .map(|_| ())
            .expect("guest text post");
    })
    .await
    .expect("post task");
    let outcome = poll.await.expect("poll join");
    assert_eq!(
        outcome,
        GuestTypedClipboard::Text {
            id: 1,
            text: String::from("late guest text"),
        },
        "the changed-during-wait payload is delivered despite id == since"
    );
    server.abort();
}
