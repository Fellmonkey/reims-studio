#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! CI simulation of the whole host<->guest clipboard exchange
//! (phase-1 spike): the real `reims-guest-bridge` server on an
//! ephemeral loopback port (`serve_on` fixture, as in the bridge's
//! own tests), a guest side built from this crate's `BridgeClient`
//! exchange functions, and a `FakePasteboard` standing in for the
//! macOS pasteboard. Runs on ubuntu/windows in the workspace gates.
//!
//! The host side posts through raw HTTP exactly like the bridge's
//! own tests (typed JSON with the `X-Reims-Clip-Origin: host`
//! header); the guest side only ever uses this crate's client.

use std::net::SocketAddr;
use std::path::PathBuf;

use reims_core::contracts::ClipboardPolicy;
use reims_guest_agent::{
    BridgeClient, ExchangeError, FakePasteboard, GuestExchangeState, Pasteboard, SAMPLE_PNG_1X1,
    apply_files_with_expected, poll_and_apply, upload_guest_files, upload_guest_image,
    upload_guest_text,
};
use reims_guest_bridge::{BridgeConfig, BridgeError, ClipboardKind, serve_on};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Fixture {
    _directory: tempfile::TempDir,
    address: SocketAddr,
    share: PathBuf,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// A bridge on an ephemeral port with the given policy (`None` keeps
/// the standalone bridge default: everything allowed).
async fn fixture_with_policy(policy: Option<ClipboardPolicy>) -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let mut config = BridgeConfig::new(0, "secret", share.clone());
    if let Some(policy) = policy {
        config = config.with_clipboard_policy(policy);
    }
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _directory: directory,
        address,
        share,
        server,
    }
}

async fn fixture() -> Fixture {
    fixture_with_policy(None).await
}

fn client(fixture: &Fixture) -> BridgeClient {
    BridgeClient::loopback(fixture.address, "secret")
}

/// Builds one authenticated raw request; `extra_headers` carries
/// whole header lines (the host origin stamp for host posts).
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
    let mut stream = TcpStream::connect(address).await.expect("connect");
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
    let files: Vec<_> = entries
        .iter()
        .map(|(name, bytes)| {
            serde_json::json!({
                "name": name,
                "data_base64": reims_guest_bridge::base64_encode(bytes),
            })
        })
        .collect();
    let body = serde_json::json!({"kind": "files", "files": files}).to_string();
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

#[tokio::test]
async fn longpoll_answers_200_for_new_and_304_for_unchanged() {
    let fixture = fixture().await;
    host_post_text(&fixture, "from the host").await;
    let guest = client(&fixture);

    // since=0 on a set slot answers at once with the new payload.
    let changed = guest.longpoll_meta(0, 0).await.expect("longpoll since=0");
    assert!(!changed.unchanged);
    let meta = changed.meta.expect("changed meta");
    assert_eq!(meta.kind, "text");
    assert_eq!(meta.id, 1);
    let policy = changed.policy.expect("policy header on 200");
    assert!(policy.enabled && policy.text && policy.files && policy.images);
    assert_eq!(policy.direction, "bidirectional");

    // since=<current id> with a wait answers 304 after the wait,
    // still carrying the policy header.
    let unchanged = guest.longpoll_meta(1, 1).await.expect("longpoll since=1");
    assert!(unchanged.unchanged);
    assert_eq!(unchanged.meta, None);
    assert!(unchanged.policy.is_some_and(|policy| policy.enabled));
}

#[tokio::test]
async fn host_to_guest_apply_covers_text_files_and_image() {
    let fixture = fixture().await;
    let guest = client(&fixture);
    let pasteboard = FakePasteboard::new();
    let mut state = GuestExchangeState::default();
    let download_dir = tempfile::tempdir().expect("download dir");

    // Text: applied, acked, recorded.
    host_post_text(&fixture, "host text").await;
    let outcome = poll_and_apply(&guest, &pasteboard, &mut state, download_dir.path(), 0)
        .await
        .expect("apply text");
    assert_eq!(
        outcome,
        Some(reims_guest_agent::ApplyOutcome::Applied { id: 1 })
    );
    assert_eq!(
        pasteboard.text().expect("text").as_deref(),
        Some("host text")
    );
    assert_eq!(guest.get_ack().await.expect("ack"), 1);
    assert_eq!(state.host_last_id, 1);

    // Files: bytes downloaded and size-verified into
    // download_dir/clip-<id>/, paths published, then acked.
    host_post_files(&fixture, &[("a.txt", b"AAA"), ("отчёт.bin", &[0, 1, 2, 3])]).await;
    let outcome = poll_and_apply(&guest, &pasteboard, &mut state, download_dir.path(), 0)
        .await
        .expect("apply files");
    assert_eq!(
        outcome,
        Some(reims_guest_agent::ApplyOutcome::Applied { id: 2 })
    );
    let probe = pasteboard.probe().expect("probe");
    assert_eq!(probe.file_paths().len(), 2);
    assert!(probe.url_paths == probe.file_paths().to_vec());
    let first = download_dir.path().join("clip-2").join("a.txt");
    let second = download_dir.path().join("clip-2").join("отчёт.bin");
    assert_eq!(tokio::fs::read(&first).await.expect("a.txt"), b"AAA");
    assert_eq!(
        tokio::fs::read(&second).await.expect("report"),
        [0, 1, 2, 3]
    );
    assert_eq!(
        probe.file_paths(),
        [
            first.to_string_lossy().as_ref(),
            second.to_string_lossy().as_ref()
        ]
    );
    assert_eq!(guest.get_ack().await.expect("ack"), 2);

    // Image: PNG bytes land on the pasteboard untouched.
    let body = serde_json::json!({
        "kind": "image",
        "png_base64": reims_guest_bridge::base64_encode(&SAMPLE_PNG_1X1),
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
    let outcome = poll_and_apply(&guest, &pasteboard, &mut state, download_dir.path(), 0)
        .await
        .expect("apply image");
    assert_eq!(
        outcome,
        Some(reims_guest_agent::ApplyOutcome::Applied { id: 3 })
    );
    assert_eq!(
        pasteboard.image_png().expect("image").as_deref(),
        Some(SAMPLE_PNG_1X1.as_slice())
    );
    assert_eq!(guest.get_ack().await.expect("ack"), 3);
    assert_eq!(state.host_last_id, 3);
}

#[tokio::test]
async fn guest_to_host_uploads_and_echo_suppression_holds() {
    let fixture = fixture().await;
    let guest = client(&fixture);
    let pasteboard = FakePasteboard::new();
    let mut state = GuestExchangeState::default();
    let scratch = tempfile::tempdir().expect("guest scratch");
    let download_dir = scratch.path().join("downloads");

    // Text up, server id remembered, next poll sees its own echo as
    // already-seen: no re-apply, pasteboard counter unchanged.
    pasteboard.user_copy_text("guest text");
    let text_id = upload_guest_text(&guest, &pasteboard, &mut state)
        .await
        .expect("upload text");
    assert_eq!(text_id, 1);
    assert_eq!(state.host_last_id, 1);
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b"", ""),
    )
    .await;
    assert_eq!(
        body_of(&response),
        b"kind=text\nid=1\n",
        "host sees the guest text meta"
    );
    let cc_before = pasteboard.probe().expect("probe").change_count;
    let outcome = poll_and_apply(&guest, &pasteboard, &mut state, &download_dir, 0)
        .await
        .expect("echo poll");
    assert_eq!(outcome, None);
    assert_eq!(pasteboard.probe().expect("probe").change_count, cc_before);
    assert_eq!(
        pasteboard.text().expect("text").as_deref(),
        Some("guest text")
    );

    // Image up (raw PNG endpoint), echoed-suppressed the same way.
    pasteboard.user_copy_image_png(&SAMPLE_PNG_1X1);
    let image_id = upload_guest_image(&guest, &pasteboard, &mut state)
        .await
        .expect("upload image");
    assert_eq!(image_id, 2);
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard/image", b"", ""),
    )
    .await;
    assert_eq!(status_of(&response), 200);
    assert_eq!(body_of(&response), SAMPLE_PNG_1X1.as_slice());

    // Files up: portal bytes + from-files registration; the server
    // assigns the id and the bridge's own wire type parses back.
    let spaced = scratch.path().join("guest note.txt");
    let unicode = scratch.path().join("данные.bin");
    tokio::fs::write(&spaced, b"spaced-bytes")
        .await
        .expect("write spaced");
    tokio::fs::write(&unicode, [9, 8, 7])
        .await
        .expect("write unicode");
    let files_id = upload_guest_files(&guest, &[spaced, unicode], &mut state)
        .await
        .expect("upload files");
    assert_eq!(files_id, 3);
    assert_eq!(state.host_last_id, 3);

    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b"", ""),
    )
    .await;
    assert_eq!(status_of(&response), 200);
    let meta: reims_guest_bridge::ClipboardMeta =
        serde_json::from_slice(body_of(&response)).expect("bridge meta parses");
    assert_eq!(meta.kind, ClipboardKind::Files);
    assert_eq!(meta.id, 3);
    assert_eq!(
        meta.files,
        vec![
            reims_guest_bridge::ClipboardFileMeta {
                name: String::from("guest note.txt"),
                size: 12,
            },
            reims_guest_bridge::ClipboardFileMeta {
                name: String::from("данные.bin"),
                size: 3,
            },
        ]
    );
    // The registered bytes are downloadable under the assigned id.
    let response = raw_request(
        fixture.address,
        &http_request("GET", "/clipboard/bytes/3/guest%20note.txt", b"", ""),
    )
    .await;
    assert_eq!(status_of(&response), 200);
    assert_eq!(body_of(&response), b"spaced-bytes");
    // The portal copy is NOT on the flat share root: the batch was
    // staged isolated bridge-side under its upload id and the staging
    // dir was removed at registration (the payload owns the bytes).
    assert!(
        !fixture.share.join("данные.bin").exists(),
        "no flat portal copy left in the share root"
    );
    assert!(
        !fixture
            .share
            .join(".portal-uploads")
            .join("3")
            .join("данные.bin")
            .exists(),
        "staging dir cleaned at registration"
    );

    // Echo suppression holds for the files payload too.
    let cc_before = pasteboard.probe().expect("probe").change_count;
    let outcome = poll_and_apply(&guest, &pasteboard, &mut state, &download_dir, 0)
        .await
        .expect("files echo poll");
    assert_eq!(outcome, None);
    assert_eq!(pasteboard.probe().expect("probe").change_count, cc_before);
}

#[tokio::test]
async fn g2h_two_payloads_same_name_do_not_overwrite_each_other() {
    // Two consecutive guest payloads carry the same original name:
    // the second batch's portal upload (staged isolated bridge-side)
    // must not clobber the first payload's bytes before the host
    // downloads them by payload id, and neither batch ever lands as a
    // flat portal copy in the share root.
    let fixture = fixture().await;
    let guest = client(&fixture);
    let mut state = GuestExchangeState::default();
    let scratch = tempfile::tempdir().expect("guest scratch");

    let first = scratch.path().join("a").join("мой отчёт.txt");
    tokio::fs::create_dir_all(first.parent().expect("parent a"))
        .await
        .expect("dir a");
    tokio::fs::write(&first, b"payload-one")
        .await
        .expect("write first");
    let first_id = upload_guest_files(&guest, &[first], &mut state)
        .await
        .expect("upload first");
    assert_eq!(first_id, 1);

    // Second batch reaches the portal (isolated staging) but has not
    // registered yet: payload 1 must still download byte-exact.
    guest
        .upload_portal_file_with_upload_id("мой отчёт.txt", b"payload-two", Some(77))
        .await
        .expect("portal upload second");
    assert!(
        !fixture.share.join("мой отчёт.txt").exists(),
        "no flat portal copy in the share root"
    );
    let response = raw_request(
        fixture.address,
        &http_request(
            "GET",
            "/clipboard/bytes/1/%D0%BC%D0%BE%D0%B9%20%D0%BE%D1%82%D1%87%D1%91%D1%82.txt",
            b"",
            "",
        ),
    )
    .await;
    assert_eq!(status_of(&response), 200);
    assert_eq!(
        body_of(&response),
        b"payload-one",
        "first payload intact before its download"
    );

    // The second batch registers under the same original name with its
    // own bytes; the first payload remains the download the host took.
    let second = scratch.path().join("b").join("мой отчёт.txt");
    tokio::fs::create_dir_all(second.parent().expect("parent b"))
        .await
        .expect("dir b");
    tokio::fs::write(&second, b"payload-two")
        .await
        .expect("write second");
    let second_id = upload_guest_files(&guest, &[second], &mut state)
        .await
        .expect("upload second");
    assert_eq!(second_id, 2);
    let downloaded = guest
        .download_clipboard_file(2, "мой отчёт.txt", 11)
        .await
        .expect("download second payload");
    assert_eq!(downloaded, b"payload-two");
    assert!(
        !fixture.share.join("мой отчёт.txt").exists(),
        "still no flat portal copy after registration"
    );
}

#[tokio::test]
async fn disabled_policy_answers_503_to_poll_and_upload() {
    let fixture = fixture_with_policy(Some(ClipboardPolicy {
        enabled: false,
        ..ClipboardPolicy::default()
    }))
    .await;
    let guest = client(&fixture);
    let pasteboard = FakePasteboard::new();
    pasteboard.user_copy_text("must not travel");
    let mut state = GuestExchangeState::default();
    let download_dir = tempfile::tempdir().expect("download dir");

    let error = guest
        .longpoll_meta(0, 0)
        .await
        .expect_err("disabled longpoll");
    assert_eq!(error.status(), Some(503), "longpoll: {error}");

    let error = poll_and_apply(&guest, &pasteboard, &mut state, download_dir.path(), 0)
        .await
        .expect_err("disabled poll_and_apply");
    assert_eq!(error.status(), Some(503), "apply: {error}");
    assert_eq!(state.host_last_id, 0);

    let error = upload_guest_text(&guest, &pasteboard, &mut state)
        .await
        .expect_err("disabled upload");
    assert_eq!(error.status(), Some(503), "upload: {error}");
}

#[tokio::test]
async fn forbidden_kinds_answer_403_on_upload() {
    // Text-only policy: image and files guest uploads are refused,
    // text still flows.
    let fixture = fixture_with_policy(Some(ClipboardPolicy::default())).await;
    let guest = client(&fixture);
    let pasteboard = FakePasteboard::new();
    let mut state = GuestExchangeState::default();

    pasteboard.user_copy_image_png(&SAMPLE_PNG_1X1);
    let error = upload_guest_image(&guest, &pasteboard, &mut state)
        .await
        .expect_err("image upload under text-only policy");
    assert_eq!(error.status(), Some(403), "image: {error}");
    assert_eq!(state.host_last_id, 0);

    let scratch = tempfile::tempdir().expect("guest scratch");
    let local = scratch.path().join("refused.txt");
    tokio::fs::write(&local, b"refused")
        .await
        .expect("write local");
    let error = upload_guest_files(&guest, &[local], &mut state)
        .await
        .expect_err("files upload under text-only policy");
    assert_eq!(error.status(), Some(403), "files: {error}");
    assert_eq!(state.host_last_id, 0);

    pasteboard.user_copy_text("allowed");
    let id = upload_guest_text(&guest, &pasteboard, &mut state)
        .await
        .expect("text upload under text-only policy");
    assert_eq!(id, 1);
}

#[tokio::test]
async fn size_mismatch_refuses_the_whole_files_apply() {
    let fixture = fixture().await;
    let guest = client(&fixture);
    let pasteboard = FakePasteboard::new();
    let download_dir = tempfile::tempdir().expect("download dir");

    host_post_files(&fixture, &[("a.txt", b"AAA"), ("b.txt", b"BBBB")]).await;
    let cc_before = pasteboard.probe().expect("probe").change_count;

    // The guest-side guard: meta advertised 4 bytes for a.txt but
    // the download delivers 3 (here: a deliberately wrong
    // expectation list, as a tampered/stale meta would produce).
    let error = apply_files_with_expected(
        &guest,
        &pasteboard,
        download_dir.path(),
        1,
        &[("a.txt".to_owned(), 4), ("b.txt".to_owned(), 4)],
    )
    .await
    .expect_err("size mismatch");
    assert!(
        matches!(
            error,
            ExchangeError::SizeMismatch {
                name: ref by_name,
                expected: 4,
                actual: 3,
            } if by_name == "a.txt"
        ),
        "got: {error}"
    );
    // Nothing applied, nothing acked: the payload stays unseen.
    assert_eq!(pasteboard.probe().expect("probe").change_count, cc_before);
    assert!(pasteboard.probe().expect("probe").file_paths().is_empty());
    assert_eq!(guest.get_ack().await.expect("ack"), 0);
    assert!(!download_dir.path().join("clip-1").exists());
}
