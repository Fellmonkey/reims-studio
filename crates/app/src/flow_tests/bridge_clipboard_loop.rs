//! The clipboard loop against an in-process bridge: the text round trip
//! through the real bridge, the typed files post and its method stamp, and
//! the tick gating of the guest longpoll. Split from `bridge_clipboard.rs`
//! to keep every file reviewable.

use crate::Message;
use crate::Studio;
use crate::test_support::boot_with_root;
use crate::update;
use reims_core::prelude::ClipboardPolicy;
use std::path::Path;

/// The bearer token the in-process bridge below serves with; the studio is
/// wired to the same value so both halves authenticate.
const BRIDGE_TOKEN: &str = "flow-test-token";

/// One in-process guest bridge on an ephemeral loopback port, serving
/// `root/share` under `policy` (the same policy the studio form carries).
/// The caller aborts the returned server task.
async fn spawn_in_process_bridge(
    root: &Path,
    policy: ClipboardPolicy,
) -> (
    u16,
    tokio::task::JoinHandle<Result<(), reims_guest_bridge::BridgeError>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let config = reims_guest_bridge::BridgeConfig::new(port, BRIDGE_TOKEN, root.join("share"))
        .with_clipboard_policy(policy);
    (
        port,
        tokio::spawn(reims_guest_bridge::serve_on(listener, config)),
    )
}

/// A booted studio wired to the in-process bridge: the form owns the same
/// policy the bridge serves, and the VM/agent flags the clipboard contours
/// gate on are set as a running session would have them (with no saved VM,
/// the boot stage is not the Dashboard, so the tick never restarts a
/// bridge over the test's own listener).
fn bridge_ready_studio(root: &Path, port: u16, policy: ClipboardPolicy) -> Studio {
    let mut studio = boot_with_root(root);
    studio.form.bridge_port = port.to_string();
    studio.form.clipboard = policy;
    studio.bridge.token = String::from(BRIDGE_TOKEN);
    studio.vm.launched = true;
    studio.bridge.healthy = true;
    // Park the tray-creation retry for the single tick these tests run. On
    // Linux the first tick would otherwise spawn the off-thread
    // StatusNotifierWatcher probe, and the next studio's tick would not:
    // the probe's `IN_FLIGHT` static stays set because tests never run the
    // task. Tick unit counts would then differ per platform for reasons
    // unrelated to the clipboard contour.
    studio.tray.init_retry_ticks = 1;
    studio
}

/// The host text post on a worker (the same blocking call the capture task
/// wraps in `spawn_blocking`).
async fn post_host_text(port: u16, text: &'static str) {
    tokio::task::spawn_blocking(move || {
        crate::bridge::post_clipboard(port, BRIDGE_TOKEN, 0, text, crate::i18n::Locale::ENGLISH)
    })
    .await
    .expect("post task")
    .expect("host text post");
}

/// A guest-origin text post on a worker: no `X-Reims-Clip-Origin` header,
/// which is exactly what the bridge reads as "the guest wrote this".
async fn post_guest_text(port: u16, text: &'static str) {
    tokio::task::spawn_blocking(move || {
        let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
        agent
            .post(&format!("http://127.0.0.1:{port}/clipboard"))
            .header("Authorization", format!("Bearer {BRIDGE_TOKEN}"))
            .send(text)
            .map(|_| ())
            .expect("guest text post");
    })
    .await
    .expect("post task");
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

/// The bridge's typed clipboard metadata for the current payload.
async fn bridge_meta(port: u16) -> reims_guest_bridge::ClipboardMeta {
    serde_json::from_str(&bridge_get(port, "/clipboard.json").await).expect("meta json")
}

/// One longpoll with `wait=0`: `Ok(id)` when a payload after `since` is
/// offered, `Err(status)` otherwise (`304` = nothing new).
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
                // ureq 3 hands a 304 back as an empty response (it is not
                // an error status), but the clipboard worker also matches
                // it as `Err(StatusCode(304))`; treat both as "nothing
                // new" so this helper does not depend on that detail.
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

/// The guest-to-host longpoll worker, exactly as the clipboard task runs it.
async fn poll_guest_text(
    root: &Path,
    port: u16,
    since: u64,
    policy: ClipboardPolicy,
) -> crate::bridge::GuestTypedClipboard {
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        crate::bridge::guest_typed_clipboard(
            port,
            BRIDGE_TOKEN,
            &root,
            &|| None,
            "",
            since,
            &policy,
            &crate::bridge::PlatformHostClipboard,
        )
    })
    .await
    .expect("guest poll task")
    .expect("guest poll")
}

/// The whole loop against a real in-process bridge: a host text post is
/// served back by `GET /clipboard`, the tick arms the guest longpoll, its
/// worker answers the host's own payload back as the echo the handler must
/// suppress (no OS write, ids advance), the cursor records the consumed id
/// so the next poll does not re-offer it, and a guest-origin post then yields
/// a real host write task with the guards updated.
#[tokio::test]
async fn clipboard_loop_round_trips_through_a_real_bridge() {
    let directory = tempfile::tempdir().expect("temp dir");
    let policy = ClipboardPolicy::default();
    let (port, server) = spawn_in_process_bridge(directory.path(), policy).await;
    let mut studio = bridge_ready_studio(directory.path(), port, policy);

    // The echo guards stamp only when the bridge accepts the post (the
    // capture decision no longer pre-stamps them). Tests never run iced
    // tasks, so the post and its answer are driven by hand below.
    studio.bridge.clipboard_capture_pending = true;
    let generation = studio.bridge.clipboard_capture_generation;
    let host_post = update(
        &mut studio,
        Message::HostClipboardRead(crate::bridge::HostClipboardReadAnswer {
            generation,
            result: Ok(Some(String::from("host text"))),
        }),
    );
    assert!(host_post.units() > 0, "changed host text posts");
    assert_eq!(
        studio.bridge.clipboard_local, "",
        "not stamped before the bridge accepts the post"
    );
    assert_eq!(studio.bridge.clipboard_remote, "");
    drop(host_post);

    // Host -> bridge: the post is served back by the plaintext GET.
    post_host_text(port, "host text").await;
    assert_eq!(bridge_get(port, "/clipboard").await, "host text");
    // The post's answer stamps both guards with the accepted text.
    let _ = update(
        &mut studio,
        Message::ClipboardPosted(crate::bridge::HostTextPosted {
            generation,
            result: Ok(String::from("host text")),
        }),
    );
    assert_eq!(studio.bridge.clipboard_local, "host text");
    assert_eq!(studio.bridge.clipboard_remote, "host text");

    // The tick arms the guest-to-host longpoll (its g2h gate).
    let tick = update(&mut studio, Message::Tick);
    assert!(
        studio.bridge.clipboard_guest_pending,
        "the tick starts the guest longpoll"
    );
    assert!(tick.units() > 0);
    drop(tick);

    // The worker answers the host's own payload back: the echo.
    let crate::bridge::GuestTypedClipboard::Text { id, text } =
        poll_guest_text(directory.path(), port, 0, policy).await
    else {
        panic!("the host's text payload comes back as text");
    };
    assert_eq!((id, text.as_str()), (1, "host text"));

    // The echo guard suppresses it: no OS write, and the ids advance so the
    // longpoll does not offer it again.
    let echo = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text { id, text })),
    );
    assert_eq!(echo.units(), 0, "an echo must not write the host clipboard");
    assert!(!studio.bridge.clipboard_guest_pending);
    assert_eq!(studio.bridge.clipboard_applied_id, 1);
    assert_eq!(studio.bridge.clipboard_guest_since, 1);

    // The poll position is the cursor the guest advances on: the consumed
    // id is recorded in the studio, so a poll from it has nothing to
    // re-offer. A cursor left at 0 would re-offer id 1.
    let consumed = studio.bridge.clipboard_guest_since;
    assert_eq!(consumed, 1, "the consumed id advances the poll position");
    assert_eq!(
        bridge_poll_id(port, consumed).await,
        Err(304),
        "a consumed id is not re-offered"
    );

    // Guest -> host: a guest-origin post is the next payload...
    post_guest_text(port, "guest text").await;
    let crate::bridge::GuestTypedClipboard::Text { id, text } =
        poll_guest_text(directory.path(), port, 1, policy).await
    else {
        panic!("the guest's text comes back as text");
    };
    assert_eq!((id, text.as_str()), (2, "guest text"));
    // ...and applying it is a real OS write task; the guards stamp only
    // once the write confirms (GuestTextWritten).
    let written = text.clone();
    let applied = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text { id, text })),
    );
    assert!(
        applied.units() > 0,
        "new guest text writes the host clipboard"
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 1,
        "not consumed before the write confirms"
    );
    let _ = update(
        &mut studio,
        Message::GuestTextWritten {
            id,
            text: written,
            result: Ok(()),
        },
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 2);
    assert_eq!(studio.bridge.clipboard_guest_since, 2);
    assert_eq!(studio.bridge.clipboard_local, "guest text");
    assert_eq!(studio.bridge.clipboard_remote, "guest text");
    assert!(studio.bridge.agent_active);

    server.abort();
}

/// The typed files post the capture task runs really reaches the bridge,
/// and the decided transfer method rides into the payload meta the guest
/// overlay reads. The stamp is the argument, not a constant: a second post
/// with `copy` flips the meta's method.
#[tokio::test]
async fn typed_host_files_reach_the_bridge_with_the_method_stamp() {
    use reims_guest_bridge::{ClipboardFileMeta, ClipboardKind, ClipboardMethod};

    let directory = tempfile::tempdir().expect("temp dir");
    let policy = ClipboardPolicy {
        sync_files: true,
        ..ClipboardPolicy::default()
    };
    let (port, server) = spawn_in_process_bridge(directory.path(), policy).await;

    let entries = vec![(String::from("notes.txt"), b"hello".to_vec())];
    let first_entries = entries.clone();
    let fingerprint = tokio::task::spawn_blocking(move || {
        let capture = crate::bridge::HostTypedCapture::Files {
            sequence: 3,
            entries: first_entries,
        };
        crate::bridge::post_typed_clipboard(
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
    .expect("typed files post");
    assert_eq!(fingerprint, "notes.txt:5");

    let meta = bridge_meta(port).await;
    assert_eq!(meta.kind, ClipboardKind::Files);
    assert_eq!(meta.id, 1);
    assert_eq!(meta.method, Some(ClipboardMethod::Drag));
    assert_eq!(
        meta.files,
        vec![ClipboardFileMeta {
            name: String::from("notes.txt"),
            size: 5,
        }]
    );
    // The entries' bytes really landed in the bridge's payload.
    assert_eq!(
        bridge_get(port, "/clipboard/bytes/1/notes.txt").await,
        "hello"
    );

    tokio::task::spawn_blocking(move || {
        let capture = crate::bridge::HostTypedCapture::Files {
            sequence: 4,
            entries,
        };
        crate::bridge::post_typed_clipboard(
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
    .expect("second typed files post");
    let meta = bridge_meta(port).await;
    assert_eq!(meta.id, 2);
    assert_eq!(meta.method, Some(ClipboardMethod::Copy));

    server.abort();
}

/// The tick's guest-to-host gate includes the policy, not just the session
/// flags: with the direction set host-to-guest the guest longpoll is not
/// armed. The host capture contour keeps its own gate, so the bidirectional
/// control tick differs by exactly the guest longpoll's one task unit.
#[test]
fn tick_does_not_arm_the_guest_longpoll_when_guest_to_host_is_forbidden() {
    let forbidden_dir = tempfile::tempdir().expect("temp dir");
    let forbidden_policy = ClipboardPolicy {
        direction: reims_core::prelude::ClipboardDirection::HostToGuest,
        ..ClipboardPolicy::default()
    };
    let mut forbidden = bridge_ready_studio(forbidden_dir.path(), 18777, forbidden_policy);
    let forbidden_tick = update(&mut forbidden, Message::Tick);
    assert!(
        !forbidden.bridge.clipboard_guest_pending,
        "the policy forbids guest-to-host, so no longpoll is armed"
    );

    let allowed_dir = tempfile::tempdir().expect("temp dir");
    let mut allowed = bridge_ready_studio(allowed_dir.path(), 18777, ClipboardPolicy::default());
    let allowed_tick = update(&mut allowed, Message::Tick);
    assert!(allowed.bridge.clipboard_guest_pending);
    assert_eq!(
        allowed_tick.units(),
        forbidden_tick.units() + 1,
        "the guest longpoll is exactly the one unit the forbidden tick lacks"
    );
}

/// One longpoll in flight at a time: a tick that finds
/// `clipboard_guest_pending` set must not start a second poll (the bridge
/// would then serve two waiters for the same payload). With guest-to-host
/// the only direction, the host capture contour never runs (its non-Windows
/// cadence gate included), and the fixture parks the tray retry, so the
/// idle studio's tick differs by exactly the one guest task the in-flight
/// tick must not push on every platform.
#[test]
fn a_tick_while_the_guest_longpoll_is_pending_arms_no_second_poll() {
    let policy = ClipboardPolicy {
        direction: reims_core::prelude::ClipboardDirection::GuestToHost,
        ..ClipboardPolicy::default()
    };
    let in_flight_dir = tempfile::tempdir().expect("temp dir");
    let mut in_flight = bridge_ready_studio(in_flight_dir.path(), 18777, policy);
    in_flight.bridge.clipboard_guest_pending = true;
    let in_flight_tick = update(&mut in_flight, Message::Tick);
    assert!(
        in_flight.bridge.clipboard_guest_pending,
        "the in-flight poll keeps the contour marked"
    );

    let idle_dir = tempfile::tempdir().expect("temp dir");
    let mut idle = bridge_ready_studio(idle_dir.path(), 18777, policy);
    let idle_tick = update(&mut idle, Message::Tick);
    assert!(idle.bridge.clipboard_guest_pending);
    assert_eq!(
        idle_tick.units(),
        in_flight_tick.units() + 1,
        "the idle tick starts exactly the one poll the in-flight tick must not"
    );
}
/// A guest payload skipped as policy-forbidden is still *consumed*: the
/// longpoll position advances past it while the applied mark never moves.
/// Host posts must declare the newer of the two as their causal
/// predecessor; declaring the applied-only mark made the bridge refuse the
/// host's next copy as stale until the guest posted something newer.
#[tokio::test]
async fn a_forbidden_guest_payload_does_not_freeze_the_next_host_post() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let share = directory.path().join("share");
    std::fs::create_dir_all(&share).expect("share");
    let open = reims_core::prelude::ClipboardPolicy {
        sync_files: true,
        ..reims_core::prelude::ClipboardPolicy::default()
    };
    let config =
        reims_guest_bridge::BridgeConfig::new(port, "token", &share).with_clipboard_policy(open);
    let policy_handle = config.clipboard_policy_handle();
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));

    // The guest agent posts a files payload (origin guest), taking id 1.
    let body = serde_json::json!({
        "kind": "files",
        "files": [{"name": "a.txt", "data_base64": reims_guest_bridge::base64_encode(b"AAA")}],
    })
    .to_string();
    tokio::task::spawn_blocking(move || {
        crate::http::loopback_agent(std::time::Duration::from_secs(2))
            .post(&format!("http://127.0.0.1:{port}/clipboard.json"))
            .header("Authorization", "Bearer token")
            .header("X-Reims-Origin", "guest")
            .header("Content-Type", "application/json")
            .send(body)
            .expect("guest files post");
    })
    .await
    .expect("guest post task");

    // Host-to-guest-only policy: files stay an enabled kind (no revoke),
    // but the guest-to-host direction is off, so the host longpoll reads
    // the payload as forbidden and downloads nothing.
    let policy = reims_core::prelude::ClipboardPolicy {
        direction: reims_core::prelude::ClipboardDirection::HostToGuest,
        sync_files: true,
        ..reims_core::prelude::ClipboardPolicy::default()
    };
    *policy_handle
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    let root = directory.path().to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::bridge::guest_typed_clipboard(
            port,
            "token",
            &root,
            &|| None,
            "",
            0,
            &policy,
            &crate::bridge::PlatformHostClipboard,
        )
    })
    .await
    .expect("host read task")
    .expect("host typed clipboard");
    assert_eq!(
        outcome,
        crate::bridge::GuestTypedClipboard::Forbidden {
            id: 1,
            kind: reims_core::prelude::ClipKind::Files,
        }
    );

    // The handler only advances the longpoll position for it.
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_guest_pending = true;
    let _ = update(&mut studio, Message::GuestTypedClipboard(Ok(outcome)));
    assert_eq!(studio.bridge.clipboard_guest_since, 1);
    assert_eq!(studio.bridge.clipboard_applied_id, 0);
    assert_eq!(studio.bridge.clipboard_seen_id(), 1);

    // Negative control: the applied-only mark predates the slot content,
    // so the bridge refuses the host post as stale.
    let refused = tokio::task::spawn_blocking(move || {
        crate::bridge::post_clipboard(port, "token", 0, "host text", crate::i18n::Locale::ENGLISH)
    })
    .await
    .expect("post task");
    assert!(refused.is_err(), "seen=0 must be refused against payload 1");

    // The honest seen-id is admitted and supersedes the forbidden payload.
    let seen = studio.bridge.clipboard_seen_id();
    tokio::task::spawn_blocking(move || {
        crate::bridge::post_clipboard(
            port,
            "token",
            seen,
            "host text",
            crate::i18n::Locale::ENGLISH,
        )
    })
    .await
    .expect("post task")
    .expect("the host post supersedes the forbidden payload");
    server.abort();
}
