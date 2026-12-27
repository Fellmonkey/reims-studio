//! Host-side clipboard handler tests: transient text-read retries, stale
//! text guards after files/image payloads, bounded guest files/image
//! retries with backoff, the optimistic self-echo guard and the probe /
//! capture separation.

use crate::Message;
use crate::Studio;
use crate::test_support::boot_with_root;
use crate::update;
use reims_core::prelude::{ClipKind, ClipboardPolicy};
use std::path::Path;

fn text_only_studio(root: &Path) -> Studio {
    let mut studio = boot_with_root(root);
    let policy = ClipboardPolicy::default();
    studio.form.clipboard = policy;
    studio.bridge.clipboard_host_policy_seen = policy;
    studio
}

fn files_studio(root: &Path) -> Studio {
    let mut studio = boot_with_root(root);
    let policy = ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    };
    studio.form.clipboard = policy;
    studio.bridge.clipboard_host_policy_seen = policy;
    studio
}

/// Opens a capture round the way the tick does (generation bumped, slot
/// held) and returns its generation.
fn begin_capture(studio: &mut Studio) -> u64 {
    studio.bridge.clipboard_capture_generation =
        studio.bridge.clipboard_capture_generation.wrapping_add(1);
    studio.bridge.clipboard_capture_pending = true;
    studio.bridge.clipboard_capture_generation
}

fn host_read(generation: u64, result: Result<Option<String>, String>) -> Message {
    Message::HostClipboardRead(crate::bridge::HostClipboardReadAnswer { generation, result })
}

fn host_posted(generation: u64, result: Result<String, String>) -> Message {
    Message::ClipboardPosted(crate::bridge::HostTextPosted {
        generation,
        result: result.map_err(|message| crate::bridge::ClipboardPostError {
            status: None,
            message,
        }),
    })
}

fn typed_posted(generation: u64, result: Result<(String, u32), String>) -> Message {
    Message::TypedClipboardPosted(crate::bridge::HostTypedPosted {
        generation,
        result: result.map_err(|message| crate::bridge::ClipboardPostError {
            status: None,
            message,
        }),
    })
}

fn capture_answer(generation: u64, capture: crate::bridge::HostTypedCapture) -> Message {
    Message::HostTypedClipboard(crate::bridge::HostTypedCaptureAnswer {
        generation,
        capture,
    })
}

/// A host text post stamps the echo guards only once the bridge accepted
/// it: a failed post must leave them untouched so the next capture round
/// retries the same text instead of treating it as already synced.
#[test]
fn a_failed_host_text_post_is_retried() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = text_only_studio(directory.path());
    studio.bridge.clipboard_local = String::from("old");
    studio.bridge.clipboard_remote = String::from("old");

    let generation = begin_capture(&mut studio);
    let task = update(
        &mut studio,
        host_read(generation, Ok(Some(String::from("fresh")))),
    );
    assert!(task.units() > 0, "a changed text starts the post");
    assert_eq!(
        studio.bridge.clipboard_local, "old",
        "the post in flight is not stamped yet"
    );
    assert_eq!(
        studio.bridge.clipboard_expected_host_text.as_deref(),
        Some("fresh"),
        "the post is marked as expected before its reply"
    );

    let _ = update(
        &mut studio,
        host_posted(generation, Err(String::from("bridge unreachable"))),
    );
    assert_eq!(
        studio.bridge.clipboard_local, "old",
        "a failed post leaves the echo guard so it retries"
    );
    assert_eq!(studio.bridge.clipboard_remote, "old");
    assert_eq!(
        studio.bridge.clipboard_expected_host_text, None,
        "a failed post clears the optimistic guard"
    );

    // The same host text is posted again (it still differs from both
    // guards), and only this success stamps them.
    let generation = begin_capture(&mut studio);
    let task = update(
        &mut studio,
        host_read(generation, Ok(Some(String::from("fresh")))),
    );
    assert!(task.units() > 0, "the failed text is retried");
    let _ = update(
        &mut studio,
        host_posted(generation, Ok(String::from("fresh"))),
    );
    assert_eq!(studio.bridge.clipboard_local, "fresh");
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
}

/// A failed clipboard post delivered nothing, so the Windows capture
/// probe must forget the sequence it remembered at round start: the next
/// tick then retries the same clipboard content instead of waiting for
/// the next change. A successful post keeps the probe.
#[test]
fn a_failed_clipboard_post_forgets_the_probed_sequence() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = text_only_studio(directory.path());
    // The text post contour.
    studio.bridge.clipboard_probe_sequence = 41;
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        host_posted(generation, Err(String::from("bridge unreachable"))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 0,
        "a failed text post must be retried"
    );
    studio.bridge.clipboard_probe_sequence = 42;
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        host_posted(generation, Ok(String::from("posted"))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 42,
        "a successful post keeps the probe"
    );
    // The typed (files/image) post contour.
    studio.bridge.clipboard_probe_sequence = 43;
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        typed_posted(generation, Err(String::from("bridge unreachable"))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 0,
        "a failed typed post must be retried"
    );
    studio.bridge.clipboard_probe_sequence = 44;
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        typed_posted(generation, Ok((String::from("a.txt:5"), 44))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 44,
        "a successful typed post keeps the probe"
    );
}

/// A busy typed capture returns the previous sequence: the handler keeps
/// it uncommitted and forgets the probed sequence so the next tick retries;
/// an absent format advances to the new sequence and settles.
#[test]
fn a_busy_typed_capture_does_not_commit_the_new_sequence() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = files_studio(directory.path());
    studio.bridge.clipboard_sequence = 5;
    studio.bridge.clipboard_probe_sequence = 9;
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        capture_answer(generation, crate::bridge::HostTypedCapture::Unchanged(5)),
    );
    assert_eq!(
        studio.bridge.clipboard_sequence, 5,
        "the old sequence stays when the clipboard was busy"
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 0,
        "the tick probe is forgotten so the next tick retries"
    );
    assert!(!studio.bridge.clipboard_capture_pending);

    let mut studio = files_studio(directory.path());
    studio.bridge.clipboard_sequence = 5;
    studio.bridge.clipboard_probe_sequence = 9;
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        capture_answer(generation, crate::bridge::HostTypedCapture::Unchanged(9)),
    );
    assert_eq!(
        studio.bridge.clipboard_sequence, 9,
        "an absent typed format commits the new sequence"
    );
    assert_eq!(studio.bridge.clipboard_probe_sequence, 9);
    assert!(!studio.bridge.clipboard_capture_pending);
}

/// A typed payload becomes the latest synchronized content: the text
/// echo guards from before the files/image round are cleared, so a later
/// host text equal to that old value is posted instead of being swallowed.
#[test]
fn stale_text_guards_are_cleared_after_a_typed_payload() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = text_only_studio(directory.path());
    studio.bridge.clipboard_local = String::from("T");
    studio.bridge.clipboard_remote = String::from("T");

    // A successful typed host post clears the old text guards.
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        typed_posted(generation, Ok((String::from("a.txt:1"), 77))),
    );
    assert!(studio.bridge.clipboard_local.is_empty());
    assert!(studio.bridge.clipboard_remote.is_empty());
    assert_eq!(studio.bridge.clipboard_posted_fingerprint, "a.txt:1");

    let generation = begin_capture(&mut studio);
    let task = update(
        &mut studio,
        host_read(generation, Ok(Some(String::from("T")))),
    );
    assert!(
        task.units() > 0,
        "a host text equal to the pre-image text is posted again"
    );

    // A settled guest files payload also clears the old text guards.
    let mut studio = files_studio(directory.path());
    studio.bridge.clipboard_local = String::from("T");
    studio.bridge.clipboard_remote = String::from("T");
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Files {
            id: 4,
            dir: directory.path().join("clipboard-guest/4"),
            delivery: crate::bridge::FilesDelivery::Folder { files: Vec::new() },
        })),
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 4);
    assert!(studio.bridge.clipboard_local.is_empty());
    assert!(studio.bridge.clipboard_remote.is_empty());

    // And a settled guest image payload does the same.
    studio.bridge.clipboard_local = String::from("T");
    studio.bridge.clipboard_remote = String::from("T");
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Image {
            id: 5,
            dir: directory.path().join("clipboard-guest/5"),
            write: crate::bridge::ClipboardWrite::Unsupported,
        })),
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 5);
    assert!(studio.bridge.clipboard_local.is_empty());
    assert!(studio.bridge.clipboard_remote.is_empty());
}

/// A guest files payload the host cannot apply is retried a bounded number
/// of times (with tick backoff), then its id is consumed: the staged
/// folder stays as the delivery and the bridge's causal admission no
/// longer refuses the next host text post with 409.
#[tokio::test]
async fn a_stuck_guest_files_payload_is_consumed_after_bounded_retries() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let policy = ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    };
    let config = reims_guest_bridge::BridgeConfig::new(port, "token", directory.path())
        .with_clipboard_policy(policy);
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));

    // The guest posts files taking payload id 1 (origin guest).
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

    let mut studio = files_studio(directory.path());
    studio.form.bridge_port = port.to_string();
    studio.bridge.token = String::from("token");
    studio.bridge.clipboard_local = String::from("T");
    studio.bridge.clipboard_remote = String::from("T");
    studio.ticks = 10;
    let staged = directory.path().join("clipboard-guest/1");
    std::fs::create_dir_all(&staged).expect("staged dir");

    // Before the payload is consumed, the host's stale seen-id is refused.
    let refused = tokio::task::spawn_blocking(move || {
        crate::bridge::post_clipboard(port, "token", 0, "host text", crate::i18n::Locale::ENGLISH)
    })
    .await
    .expect("post task");
    let error = refused.expect_err("a stale host post is refused with 409");
    assert!(error.is_stale_conflict(), "status 409: {error:?}");

    for attempt in 1..=3 {
        let _ = update(
            &mut studio,
            Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Files {
                id: 1,
                dir: staged.clone(),
                delivery: crate::bridge::FilesDelivery::Clipboard(
                    crate::bridge::ClipboardWrite::Failed,
                ),
            })),
        );
        if attempt < 3 {
            assert_eq!(studio.bridge.clipboard_guest_since, 0);
            assert_eq!(
                studio.bridge.clipboard_guest_typed_retry,
                Some((1, attempt))
            );
            assert!(
                studio.bridge.clipboard_guest_retry_tick > studio.ticks,
                "a failed apply is backed off before the next retry"
            );
            assert_eq!(
                studio.bridge.clipboard_local, "T",
                "guards stay until the payload is settled"
            );
        }
    }
    assert_eq!(
        studio.bridge.clipboard_guest_since, 1,
        "the stuck id is consumed after the bounded retries"
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 1);
    assert_eq!(studio.bridge.clipboard_guest_typed_retry, None);
    assert!(studio.bridge.clipboard_local.is_empty());
    assert!(studio.bridge.clipboard_remote.is_empty());

    // The honest seen-id is admitted and supersedes the failed payload.
    let seen = studio.bridge.clipboard_seen_id();
    assert_eq!(seen, 1);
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
    .expect("the host post supersedes the failed files payload");
    server.abort();
}

/// The image mirror of the stuck files payload: failed applies are bounded
/// and then consume the id so later payloads/host posts proceed.
#[test]
fn a_stuck_guest_image_payload_is_consumed_after_bounded_retries() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = files_studio(directory.path());
    studio.ticks = 5;
    studio.bridge.clipboard_local = String::from("T");
    studio.bridge.clipboard_remote = String::from("T");
    let staged = directory.path().join("clipboard-guest/9");
    std::fs::create_dir_all(&staged).expect("staged dir");

    for attempt in 1..=3 {
        let _ = update(
            &mut studio,
            Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Image {
                id: 9,
                dir: staged.clone(),
                write: crate::bridge::ClipboardWrite::Failed,
            })),
        );
        if attempt < 3 {
            assert_eq!(studio.bridge.clipboard_guest_since, 0);
            assert_eq!(
                studio.bridge.clipboard_guest_typed_retry,
                Some((9, attempt))
            );
            assert!(studio.bridge.clipboard_guest_retry_tick > studio.ticks);
        }
    }
    assert_eq!(studio.bridge.clipboard_guest_since, 9);
    assert_eq!(studio.bridge.clipboard_applied_id, 9);
    assert_eq!(studio.bridge.clipboard_guest_typed_retry, None);
    assert!(studio.bridge.clipboard_local.is_empty());
    assert!(studio.bridge.clipboard_remote.is_empty());
}

/// A guest longpoll returning the host's own in-flight text POST before
/// the POST reply must not write that text back to the OS clipboard: the
/// optimistic expected-text guard consumes it instead of dispatching a
/// clipboard write task.
#[test]
fn a_host_text_echo_before_the_post_reply_is_not_written_back() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = text_only_studio(directory.path());
    let generation = begin_capture(&mut studio);
    let post = update(
        &mut studio,
        host_read(generation, Ok(Some(String::from("H")))),
    );
    assert!(post.units() > 0, "changed host text starts a POST");
    assert_eq!(
        studio.bridge.clipboard_expected_host_text.as_deref(),
        Some("H")
    );

    let echo = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text {
            id: 1,
            text: String::from("H"),
        })),
    );
    assert_eq!(
        echo.units(),
        0,
        "the pending host text is not written back to the OS clipboard"
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 1);
    assert_eq!(studio.bridge.clipboard_guest_since, 1);
    assert_eq!(
        studio.bridge.clipboard_expected_host_text.as_deref(),
        Some("H"),
        "the guard stays until the POST reply lands"
    );

    let _ = update(&mut studio, host_posted(generation, Ok(String::from("H"))));
    assert_eq!(studio.bridge.clipboard_local, "H");
    assert_eq!(studio.bridge.clipboard_remote, "H");
    assert_eq!(studio.bridge.clipboard_expected_host_text, None);
    assert!(!studio.bridge.clipboard_capture_pending);
}

/// Probe and capture interleaving: a host capture read of H2 starts its
/// typed capture while the guest-write sequence probe is still in flight;
/// the probe answer must stamp only the sequence (never consume pending
/// text or release the capture slot), and the capture answer posts H2
/// exactly once.
#[test]
fn probe_and_capture_interleaving_posts_the_latest_text_once() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = files_studio(directory.path());
    studio.bridge.clipboard_local = String::from("old");
    studio.bridge.clipboard_remote = String::from("old");
    let generation = begin_capture(&mut studio);

    // A guest text write confirms mid-round and starts its sequence probe;
    // it must not clear the capture slot or the pending round state.
    studio.bridge.clipboard_guest_write_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestTextWritten {
            id: 3,
            text: String::from("G"),
            result: Ok(()),
        },
    );
    assert!(studio.bridge.clipboard_probe_pending);
    assert_eq!(studio.bridge.clipboard_local, "G");
    assert_eq!(studio.bridge.clipboard_remote, "G");

    // The capture read H2 arrives while the probe is pending: with typed
    // kinds allowed it defers to a typed capture round.
    let capture = update(
        &mut studio,
        host_read(generation, Ok(Some(String::from("H2")))),
    );
    assert_eq!(capture.units(), 1, "the typed capture task starts");
    assert!(studio.bridge.clipboard_capture_pending);
    assert_eq!(studio.bridge.clipboard_pending_text.as_deref(), Some("H2"));

    // A stale probe answer is ignored (neither sequence nor slot changes).
    let probe_generation = studio.bridge.clipboard_probe_generation;
    studio.bridge.clipboard_sequence = 40;
    let _ = update(
        &mut studio,
        Message::HostClipboardSequence(crate::bridge::HostSequenceProbe {
            generation: probe_generation.wrapping_sub(1),
            sequence: 41,
        }),
    );
    assert!(studio.bridge.clipboard_probe_pending);
    assert_eq!(studio.bridge.clipboard_sequence, 40);

    // The real probe answer arrives before the capture answer: it stamps
    // only the sequence and leaves the pending text and capture slot alone.
    let _ = update(
        &mut studio,
        Message::HostClipboardSequence(crate::bridge::HostSequenceProbe {
            generation: probe_generation,
            sequence: 42,
        }),
    );
    assert_eq!(studio.bridge.clipboard_sequence, 42);
    assert!(!studio.bridge.clipboard_probe_pending);
    assert_eq!(
        studio.bridge.clipboard_pending_text.as_deref(),
        Some("H2"),
        "the probe answer never consumes pending text"
    );
    assert!(
        studio.bridge.clipboard_capture_pending,
        "the probe answer never releases the capture slot"
    );
    assert_eq!(
        studio.bridge.clipboard_expected_host_text, None,
        "no host post started from the probe answer"
    );

    // The capture answer now decides the one text POST for H2.
    let posted = update(
        &mut studio,
        capture_answer(generation, crate::bridge::HostTypedCapture::Unchanged(43)),
    );
    assert_eq!(posted.units(), 1, "exactly one host text POST starts");
    assert_eq!(
        studio.bridge.clipboard_expected_host_text.as_deref(),
        Some("H2")
    );
    let _ = update(&mut studio, host_posted(generation, Ok(String::from("H2"))));
    assert_eq!(studio.bridge.clipboard_local, "H2");
    assert_eq!(studio.bridge.clipboard_remote, "H2");
    assert!(!studio.bridge.clipboard_capture_pending);
}

/// Repeated guest longpoll transport failures back off instead of
/// restarting every tick, and a successful poll clears the backoff.
#[test]
fn repeated_guest_longpoll_errors_back_off_until_a_success() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = files_studio(directory.path());
    studio.ticks = 10;
    studio.bridge.clipboard_guest_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Err(String::from("bridge unreachable"))),
    );
    assert_eq!(studio.bridge.clipboard_guest_failures, 1);
    let first = studio.bridge.clipboard_guest_retry_tick;
    assert!(first > studio.ticks);

    studio.bridge.clipboard_guest_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Err(String::from("bridge unreachable"))),
    );
    assert_eq!(studio.bridge.clipboard_guest_failures, 2);
    assert!(studio.bridge.clipboard_guest_retry_tick > first);

    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Unchanged { id: 0 })),
    );
    assert_eq!(studio.bridge.clipboard_guest_failures, 0);
    assert_eq!(studio.bridge.clipboard_guest_retry_tick, 0);
}

/// Repeated POST 409 conflicts back off exponentially (capped) instead of
/// re-posting every tick; a later successful post resets the counter.
#[test]
fn repeated_post_conflicts_back_off_with_a_cap() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = text_only_studio(directory.path());
    studio.ticks = 20;
    for failures in 1..=4 {
        let generation = begin_capture(&mut studio);
        let _ = update(
            &mut studio,
            Message::ClipboardPosted(crate::bridge::HostTextPosted {
                generation,
                result: Err(crate::bridge::ClipboardPostError {
                    status: Some(409),
                    message: String::from("stale clipboard post"),
                }),
            }),
        );
        assert_eq!(studio.bridge.clipboard_host_failures, failures);
        let expected_ticks = 20 + (1_u64 << failures.clamp(1, 3));
        assert_eq!(
            studio.bridge.clipboard_host_retry_tick, expected_ticks,
            "409 backoff at failure {failures}"
        );
    }
    let generation = begin_capture(&mut studio);
    let _ = update(
        &mut studio,
        host_posted(generation, Ok(String::from("accepted"))),
    );
    assert_eq!(studio.bridge.clipboard_host_failures, 0);
    assert_eq!(studio.bridge.clipboard_host_retry_tick, 0);
}

/// A policy-forbidden guest payload is remembered and re-offered after
/// the policy allows its kind again (rather than being lost for good).
#[test]
fn a_policy_forbidden_guest_payload_is_reoffered_after_the_policy_allows_it() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = text_only_studio(directory.path());
    studio.bridge.clipboard_guest_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Forbidden {
            id: 3,
            kind: ClipKind::Files,
        })),
    );
    assert_eq!(studio.bridge.clipboard_guest_since, 3);
    assert_eq!(studio.bridge.clipboard_applied_id, 0);
    assert_eq!(
        studio.bridge.clipboard_forbidden_skip,
        Some((3, ClipKind::Files))
    );

    // Enabling files makes the next contour tick rewind the cursor once so
    // the same payload id is offered again.
    studio.form.clipboard.sync_files = true;
    studio.bridge.clipboard_guest_pending = false;
    studio.vm.launched = true;
    studio.bridge.healthy = true;
    studio.bridge.token = String::from("reoffer-token");
    studio.form.bridge_port = String::from("18777");
    studio.tray.init_retry_ticks = 1;
    studio.ticks = 4;
    let _ = crate::update(&mut studio, Message::Tick);
    assert_eq!(
        studio.bridge.clipboard_guest_since, 2,
        "the longpoll position rewinds behind the skipped payload"
    );
    assert_eq!(studio.bridge.clipboard_forbidden_skip, None);
    assert!(studio.bridge.clipboard_guest_pending);
}
