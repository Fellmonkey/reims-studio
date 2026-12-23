//! Bridge and clipboard flow tests: dropped files, the in-process
//! bridge, clipboard sync and policy, and the frontmost-paste send
//! path. Split out of `flow_tests.rs` to keep every file reviewable.

use crate::Message;
use crate::Studio;
use crate::load_vm_config;
use crate::start_bridge;
use crate::stop_bridge;
use crate::test_support::boot_with_root;
use crate::ui::theme::Tone;
use crate::update;
use reims_core::prelude::VmConfig;
use std::path::Path;

#[test]
fn dropped_files_land_in_the_incoming_folder() {
    let directory = tempfile::tempdir().expect("temp dir");
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let source = directory.path().join("note.txt");
    std::fs::write(&source, b"hello drop").expect("source file");
    let share = directory.path().join("share");
    let summary = crate::copy_dropped_file(&source, &share, &tr).expect("copy drop");
    assert!(summary.contains("1 file"), "{summary}");
    let incoming = share.join("incoming");
    let copied = std::fs::read_dir(&incoming)
        .expect("incoming")
        .next()
        .expect("one copied file")
        .expect("entry")
        .path();
    assert_eq!(std::fs::read(&copied).expect("copied"), b"hello drop");
    // The delivered name is the original basename, byte for byte.
    assert_eq!(
        copied.file_name().expect("name").to_string_lossy(),
        "note.txt"
    );

    // A second drop of the same name never overwrites the first copy:
    // it lands under the macOS collision name instead.
    let _ = crate::copy_dropped_file(&source, &share, &tr).expect("second copy");
    let mut names: Vec<String> = std::fs::read_dir(&incoming)
        .expect("incoming")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["note copy.txt", "note.txt"]);
    assert!(crate::copy_dropped_file(&directory.path().join("missing.txt"), &share, &tr).is_err());
}

#[tokio::test]
async fn loopback_bridge_client_allows_http() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let config = reims_guest_bridge::BridgeConfig::new(port, "token", directory.path());
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));
    let url = format!("http://127.0.0.1:{port}/health");
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    // ureq is blocking: move it off the single-threaded test runtime so the
    // server task can answer while the request waits.
    let body = tokio::task::spawn_blocking(move || {
        let mut response = agent.get(&url).call().expect("loopback health request");
        response.body_mut().read_to_string().expect("body")
    })
    .await
    .expect("request task");
    assert_eq!(body, "ok");
    server.abort();
}

#[test]
fn clipboard_sync_tracks_both_directions_without_echo() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_local = String::from("old");
    studio.bridge.clipboard_remote = String::from("old");

    // The boot-seeded form policy allows typed kinds, so the host read
    // defers its text decision to the typed capture's answer; the
    // Unchanged answer then posts the text. The echo guards are stamped
    // only once the bridge accepts the post, with the text it accepted.
    let _ = update(
        &mut studio,
        Message::HostClipboardRead(Some(String::from("fresh"))),
    );
    let _ = update(
        &mut studio,
        Message::HostTypedClipboard(crate::bridge::HostTypedCapture::Unchanged(1)),
    );
    assert_eq!(
        studio.bridge.clipboard_local, "old",
        "a post in flight is not stamped yet"
    );
    assert_eq!(studio.bridge.clipboard_remote, "old");
    let _ = update(
        &mut studio,
        Message::ClipboardPosted(Ok(String::from("fresh"))),
    );
    assert_eq!(studio.bridge.clipboard_local, "fresh");
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
    assert!(!studio.bridge.clipboard_capture_pending);

    // The guest contour is separate: its pending flag clears on the
    // typed outcome, and an already-known text only advances the ids.
    studio.bridge.clipboard_guest_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text {
            id: 5,
            text: String::from("fresh"),
        })),
    );
    assert!(!studio.bridge.clipboard_guest_pending);
    assert_eq!(studio.bridge.clipboard_applied_id, 5);
    assert_eq!(studio.bridge.clipboard_guest_since, 5);
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
}

/// A payload that is the host's own echo is answered by the longpoll
/// worker as `Unchanged { id }`. The handler must move the longpoll
/// `since` past it: restarting at the same id re-reads the same payload
/// and spins (live: hundreds of reads per second until the Windows
/// ephemeral ports ran out and the bridge looked intermittently
/// unreachable from both sides).
#[test]
fn an_echoed_payload_advances_the_longpoll_past_itself() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_guest_since = 4;
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Unchanged { id: 15 })),
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 15,
        "a consumed echo must not be read again by the next longpoll"
    );
    assert_eq!(
        studio.bridge.clipboard_applied_id, 0,
        "an echo is consumed for polling, not marked applied"
    );
}

/// The guest-to-host round trip through the real bridge and the host's
/// typed longpoll: the guest agent posts copied text (no host-origin
/// marker), the host worker longpolls it back as the guest clipboard
/// payload, and the handler stamps the applied id and hands the text to
/// the host clipboard writer. Guards the whole g2h contour: bridge
/// endpoint, payload read, and message handling.
#[tokio::test]
async fn guest_clipboard_round_trips_to_the_host() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let config = reims_guest_bridge::BridgeConfig::new(port, "token", directory.path());
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));

    // The guest agent copies text: a plain post with the bearer token and
    // no `X-Reims-Clip-Origin`, which the bridge classifies as guest.
    tokio::task::spawn_blocking(move || {
        crate::http::loopback_agent(std::time::Duration::from_secs(2))
            .post(&format!("http://127.0.0.1:{port}/clipboard"))
            .header("Authorization", "Bearer token")
            .send("copied in the guest")
            .expect("guest clipboard post");
    })
    .await
    .expect("guest post task");

    // The host longpoll reads exactly that payload back (text carries
    // no folder delivery).
    let root = directory.path().to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::bridge::guest_typed_clipboard(
            port,
            "token",
            &root,
            &|| None,
            "",
            0,
            &reims_core::prelude::ClipboardPolicy::default(),
            &crate::bridge::PlatformHostClipboard,
        )
    })
    .await
    .expect("host read task")
    .expect("host typed clipboard");
    let crate::bridge::GuestTypedClipboard::Text { id, text } = outcome.clone() else {
        panic!("expected a text payload, got {outcome:?}");
    };
    assert_eq!(id, 1);
    assert_eq!(text, "copied in the guest");

    // The handler is the host-apply step: it dispatches the OS write and
    // stamps nothing until that write confirms (GuestTextWritten).
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_guest_pending = true;
    let write = update(&mut studio, Message::GuestTypedClipboard(Ok(outcome)));
    assert!(write.units() > 0, "the OS write is dispatched");
    assert_eq!(
        studio.bridge.clipboard_guest_since, 0,
        "not consumed before the write confirms"
    );
    assert!(studio.bridge.clipboard_capture_pending);
    let _ = update(
        &mut studio,
        Message::GuestTextWritten {
            id,
            text: text.clone(),
            result: Ok(()),
        },
    );
    assert_eq!(studio.bridge.clipboard_applied_id, id);
    assert_eq!(studio.bridge.clipboard_guest_since, id);
    assert_eq!(studio.bridge.clipboard_remote, "copied in the guest");
    server.abort();
}

/// The guest-to-host file round trip: the agent uploads through the
/// portal (batch-isolated), registers the batch, and the host's typed
/// longpoll downloads it into the staging folder. A direct folder
/// delivery lands the files in a real folder the user is looking at —
/// that landing IS the delivery, so the host clipboard is left
/// untouched: seeding the delivered path would turn the user's next
/// paste into a second copy of a file that already landed (Explorer's
/// Replace/Skip or self-copy dialog when the paste target already
/// holds the same-named file).
#[tokio::test]
async fn guest_files_round_trip_to_the_host() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let share = directory.path().join("share");
    std::fs::create_dir_all(&share).expect("share");
    let config = reims_guest_bridge::BridgeConfig::new(port, "token", &share);
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));

    let payload = b"guest file bytes".to_vec();
    let upload = payload.clone();
    tokio::task::spawn_blocking(move || {
        let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
        agent
            .post(&format!("http://127.0.0.1:{port}/files/g2h.txt"))
            .header("Authorization", "Bearer token")
            .header(reims_guest_bridge::PORTAL_UPLOAD_ID_HEADER, "3")
            .send(&upload[..])
            .expect("guest upload");
        agent
            .post(&format!("http://127.0.0.1:{port}/clipboard/from-files"))
            .header("Authorization", "Bearer token")
            .send("id=3\nname=g2h.txt")
            .expect("guest register");
    })
    .await
    .expect("guest task");

    let root = directory.path().join("root");
    std::fs::create_dir_all(&root).expect("root");
    // The direct destination stands in for the frontmost Explorer folder:
    // the payload is delivered there, not parked on the clipboard.
    let target = directory.path().join("delivered");
    let delivery_target = target.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::bridge::guest_typed_clipboard(
            port,
            "token",
            &root,
            &|| {
                Some(crate::bridge::FilesDeliveryTarget {
                    folder: delivery_target.clone(),
                })
            },
            "",
            0,
            &reims_core::prelude::ClipboardPolicy {
                sync_files: true,
                ..reims_core::prelude::ClipboardPolicy::default()
            },
            &crate::bridge::PlatformHostClipboard,
        )
    })
    .await
    .expect("host task")
    .expect("host typed clipboard");
    match outcome {
        crate::bridge::GuestTypedClipboard::Files { dir, delivery, .. } => {
            assert_eq!(dir, target, "the outcome names the delivery folder");
            assert_eq!(
                delivery,
                crate::bridge::FilesDelivery::Folder {
                    files: vec![target.join("g2h.txt")],
                }
            );
            assert_eq!(
                std::fs::read(target.join("g2h.txt")).expect("delivered file"),
                payload
            );
            // No clipboard assertion is possible after the signature
            // change (there is no seed seam left to record): folder
            // delivery lands once and the worker has no way to touch
            // the OS clipboard on this path at all.
        }
        other => panic!("expected files, got {other:?}"),
    }
    server.abort();
}

/// A guest file larger than ureq's built-in 10 MiB body limit must still
/// land on the host: the longpoll worker reads file and image bodies
/// under explicit policy-sized caps instead of the client default.
/// Live, a 13.5 MB guest video copy uploaded to the bridge fine but the
/// host read died on the default limit, leaving an empty staging dir and
/// no delivery (small files and text were unaffected).
#[tokio::test]
async fn guest_files_over_the_ureq_default_limit_round_trip_to_the_host() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let share = directory.path().join("share");
    std::fs::create_dir_all(&share).expect("share");
    let config = reims_guest_bridge::BridgeConfig::new(port, "token", &share);
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));

    // Just over ureq's 10 MiB default body limit, with a byte pattern so
    // a truncated or padded read cannot pass unnoticed.
    let payload: Vec<u8> = (0..11 * 1024 * 1024)
        .map(|index| u8::try_from(index % 251).expect("pattern byte"))
        .collect();
    let upload = payload.clone();
    tokio::task::spawn_blocking(move || {
        let agent = crate::http::loopback_agent(std::time::Duration::from_secs(10));
        agent
            .post(&format!("http://127.0.0.1:{port}/files/big.bin"))
            .header("Authorization", "Bearer token")
            .header(reims_guest_bridge::PORTAL_UPLOAD_ID_HEADER, "9")
            .send(&upload[..])
            .expect("guest upload");
        agent
            .post(&format!("http://127.0.0.1:{port}/clipboard/from-files"))
            .header("Authorization", "Bearer token")
            .send("id=9\nname=big.bin")
            .expect("guest register");
    })
    .await
    .expect("guest task");

    let root = directory.path().join("root");
    std::fs::create_dir_all(&root).expect("root");
    let target = directory.path().join("delivered");
    let delivery_target = target.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::bridge::guest_typed_clipboard(
            port,
            "token",
            &root,
            &|| {
                Some(crate::bridge::FilesDeliveryTarget {
                    folder: delivery_target.clone(),
                })
            },
            "",
            0,
            &reims_core::prelude::ClipboardPolicy {
                sync_files: true,
                ..reims_core::prelude::ClipboardPolicy::default()
            },
            &crate::bridge::PlatformHostClipboard,
        )
    })
    .await
    .expect("host task")
    .expect("host typed clipboard");
    match outcome {
        crate::bridge::GuestTypedClipboard::Files { delivery, .. } => {
            assert_eq!(
                delivery,
                crate::bridge::FilesDelivery::Folder {
                    files: vec![target.join("big.bin")],
                }
            );
            assert_eq!(
                std::fs::read(target.join("big.bin")).expect("delivered file"),
                payload
            );
        }
        other => panic!("expected files, got {other:?}"),
    }
    server.abort();
}

#[test]
fn clipboard_policy_messages_write_vm_toml_and_bridge_handle() {
    use reims_core::prelude::{ClipboardDirection, ClipboardPolicy};

    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("vms/macos-tahoe/vm.toml");
    std::fs::create_dir_all(path.parent().expect("vm dir")).expect("create vm dir");
    std::fs::write(
        &path,
        toml::to_string(&VmConfig::new("macos-tahoe")).expect("serialize"),
    )
    .expect("write vm.toml");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.vm_config.is_some(), "the saved VM loaded at boot");
    let handle = std::sync::Arc::new(std::sync::RwLock::new(ClipboardPolicy::default()));
    studio.bridge.clipboard_policy_handle = Some(handle.clone());

    let _ = update(&mut studio, Message::SetClipboardEnabled(false));
    let saved = std::fs::read_to_string(&path).expect("vm.toml after disable");
    assert!(saved.contains("[clipboard]"), "{saved}");
    assert!(saved.contains("enabled = false"), "{saved}");
    assert!(!handle.read().expect("policy lock").enabled);
    assert!(!studio.form.clipboard.enabled);

    let _ = update(&mut studio, Message::ToggleClipboardSyncFiles(true));
    let _ = update(
        &mut studio,
        Message::SetClipboardDirection(ClipboardDirection::GuestToHost),
    );
    let saved = std::fs::read_to_string(&path).expect("vm.toml after retune");
    assert!(saved.contains("sync_files = true"), "{saved}");
    assert!(saved.contains("direction = \"guest_to_host\""), "{saved}");
    assert!(
        !saved.contains("clipboard_files"),
        "the first policy write migrates the legacy bool off: {saved}"
    );
    let live = *handle.read().expect("policy lock");
    assert!(!live.enabled && live.sync_files);
    assert_eq!(live.direction, ClipboardDirection::GuestToHost);
    let config = load_vm_config(directory.path(), "macos-tahoe").expect("saved config");
    assert_eq!(
        reims_core::contracts::effective_clipboard_policy(&config),
        live
    );
}

#[test]
fn guest_typed_clipboard_skips_a_policy_forbidden_kind_without_applying() {
    use reims_core::prelude::ClipboardPolicy;

    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // Guest-to-host is off entirely in the form policy (no saved VM at
    // boot): a typed text outcome must not be written or marked applied.
    studio.form.clipboard = ClipboardPolicy {
        direction: reims_core::prelude::ClipboardDirection::HostToGuest,
        ..ClipboardPolicy::default()
    };
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text {
            id: 9,
            text: String::from("guest secret"),
        })),
    );
    assert_eq!(
        studio.bridge.clipboard_applied_id, 0,
        "never marked applied"
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 9,
        "since skips past it"
    );
    assert_eq!(studio.bridge.clipboard_local, "", "never written locally");
    assert!(!studio.bridge.agent_active);
}

/// A guest text payload is not marked applied and does not stamp the echo
/// guards before the OS clipboard write confirms: until then the host
/// clipboard still holds the old text, and an optimistic stamp let the
/// capture contour repost that old text as a newer host copy (the "host
/// copy survives a guest copy" bug). A failed write keeps the payload for
/// the next longpoll instead of consuming it.
#[test]
fn guest_text_is_marked_applied_only_after_the_confirmed_host_write() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_guest_since = 5;
    studio.bridge.clipboard_applied_id = 5;
    studio.bridge.clipboard_local = String::from("old-host");
    studio.bridge.clipboard_remote = String::from("old-host");

    let write = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text {
            id: 7,
            text: String::from("guest-new"),
        })),
    );
    assert_eq!(write.units(), 1, "the OS write is dispatched");
    assert_eq!(
        studio.bridge.clipboard_guest_since, 5,
        "the payload is not consumed before the write confirms"
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 5);
    assert_eq!(
        studio.bridge.clipboard_local, "old-host",
        "the guards are not stamped optimistically"
    );
    assert_eq!(studio.bridge.clipboard_remote, "old-host");
    assert!(
        studio.bridge.clipboard_capture_pending,
        "the capture contour is held while the write is in flight"
    );

    // A failed write keeps the payload for the next longpoll.
    let _ = update(
        &mut studio,
        Message::GuestTextWritten {
            id: 7,
            text: String::from("guest-new"),
            result: Err(String::from("clipboard locked")),
        },
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 5,
        "a failed write is retried, not consumed"
    );
    assert_eq!(studio.bridge.clipboard_local, "old-host");
    assert!(!studio.bridge.clipboard_capture_pending);

    // The retried write confirms: the payload is consumed, the guards are
    // stamped and the sequence probe holds the capture slot until it
    // answers.
    let _ = update(
        &mut studio,
        Message::GuestTextWritten {
            id: 7,
            text: String::from("guest-new"),
            result: Ok(()),
        },
    );
    assert_eq!(studio.bridge.clipboard_guest_since, 7);
    assert_eq!(studio.bridge.clipboard_applied_id, 7);
    assert_eq!(studio.bridge.clipboard_local, "guest-new");
    assert_eq!(studio.bridge.clipboard_remote, "guest-new");
    assert!(
        studio.bridge.clipboard_capture_pending,
        "the probe holds the capture slot until it stamps the sequence"
    );
}

/// A permanently failing host OS write is retried a bounded number of
/// times for one payload, then the id is consumed so the next payload can
/// proceed instead of the same one retrying at tick speed forever.
#[test]
fn a_failing_guest_text_write_is_retried_three_times_then_consumed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_guest_since = 5;
    studio.bridge.clipboard_applied_id = 5;

    for attempt in 1..=3 {
        let _ = update(
            &mut studio,
            Message::GuestTextWritten {
                id: 9,
                text: String::from("guest-text"),
                result: Err(String::from("clipboard locked")),
            },
        );
        if attempt < 3 {
            assert_eq!(
                studio.bridge.clipboard_guest_since, 5,
                "attempt {attempt} keeps the payload for a retry"
            );
            assert_eq!(studio.bridge.clipboard_text_retry, Some((9, attempt)));
            assert_eq!(studio.bridge.clipboard_applied_id, 5);
        }
    }
    assert_eq!(
        studio.bridge.clipboard_guest_since, 9,
        "the id is consumed once the retry budget is spent"
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 9);
    assert_eq!(studio.bridge.clipboard_text_retry, None);

    // A different payload starts with a fresh budget.
    let _ = update(
        &mut studio,
        Message::GuestTextWritten {
            id: 10,
            text: String::from("next-text"),
            result: Err(String::from("clipboard locked")),
        },
    );
    assert_eq!(studio.bridge.clipboard_text_retry, Some((10, 1)));
    assert_eq!(studio.bridge.clipboard_guest_since, 9);
}

/// A guest files payload that lands on the OS clipboard stamps its echo
/// fingerprint: the capture contour then recognises the same files as its
/// own write instead of reposting them back to the guest (the echo that
/// used to dump the guest's own file into a Desktop folder).
#[test]
fn a_guest_file_apply_stamps_the_echo_fingerprint() {
    use reims_core::prelude::ClipboardPolicy;

    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.clipboard = ClipboardPolicy {
        sync_files: true,
        ..ClipboardPolicy::default()
    };
    let staged = directory.path().join("clipboard-guest").join("7");
    std::fs::create_dir_all(&staged).expect("staging dir");
    std::fs::write(staged.join("a.txt"), b"payload").expect("staged file");
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Files {
            id: 7,
            dir: staged,
            delivery: crate::bridge::FilesDelivery::Clipboard(
                crate::bridge::ClipboardWrite::Applied,
            ),
        })),
    );
    assert_eq!(studio.bridge.clipboard_applied_id, 7);
    assert_eq!(
        studio.bridge.clipboard_posted_fingerprint, "a.txt:7",
        "the capture contour sees our own write as an echo"
    );
}

/// A launched, agent-proven studio whose form policy lets files travel
/// host-to-guest (no saved VM at boot, so the form policy is effective).
fn frontmost_ready_studio(root: &Path) -> Studio {
    use reims_core::prelude::ClipboardPolicy;

    let mut studio = boot_with_root(root);
    studio.vm.launched = true;
    studio.bridge.agent_active = true;
    studio.form.clipboard = ClipboardPolicy {
        sync_files: true,
        ..ClipboardPolicy::default()
    };
    studio
}

#[test]
fn frontmost_send_gates_refuse_without_arming_a_pending() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());
    let incoming = directory.path().join("share/incoming");
    std::fs::create_dir_all(&incoming).expect("incoming");
    std::fs::write(incoming.join("a.txt"), b"hello").expect("incoming file");

    // VM stopped: refused before anything else.
    studio.vm.launched = false;
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(studio.status.text.contains("Start the VM first"));
    studio.vm.launched = true;

    // Agent has not proved itself: refused.
    studio.bridge.agent_active = false;
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(studio.status.text.contains("has not connected yet"));
    studio.bridge.agent_active = true;

    // File sync off in the effective policy: refused, no pending armed
    // (and the write task below is never spawned, so the host clipboard
    // is untouched — the returned task is dropped unrun in tests).
    studio.form.clipboard.sync_files = false;
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Warning);
    assert!(studio.status.text.contains("file sync is off"));
}

#[test]
fn frontmost_send_without_incoming_files_says_so() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());

    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Warning);
    assert!(
        studio
            .status
            .text
            .contains("No files in the incoming folder")
    );
}

#[test]
fn frontmost_send_presses_cmd_v_once_after_publication() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());
    let incoming = directory.path().join("share/incoming");
    std::fs::create_dir_all(&incoming).expect("incoming");
    let file = incoming.join("a.txt");
    std::fs::write(&file, b"hello").expect("incoming file");

    // The click spawns the clipboard write; the write's answer arms the
    // pending (tasks are dropped unrun here, their answers are fed in).
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(
        studio.bridge.frontmost_write_pending,
        "the write-in-flight flag closes the double-click window"
    );
    let _ = update(
        &mut studio,
        Message::FrontmostClipboardWritten(Ok((vec![file], String::from("a.txt:5"), None))),
    );
    assert!(!studio.bridge.frontmost_write_pending);
    fn pending(studio: &Studio) -> &crate::state::PendingFrontmostPaste {
        studio.bridge.frontmost_paste.as_ref().expect("pending")
    }
    assert_eq!(pending(&studio).files.len(), 1);
    assert_eq!(pending(&studio).expected_fingerprint, "a.txt:5");
    assert!(!pending(&studio).sending);

    // Past the soft deadline but not yet published: no press.
    if let Some(p) = studio.bridge.frontmost_paste.as_mut() {
        p.started_at = std::time::Instant::now() - std::time::Duration::from_secs(2);
    }
    let _ = update(&mut studio, Message::Tick);
    assert!(!pending(&studio).sending, "no press before publication");

    // Published, but a staged guest paste owns the chord: still no press.
    studio.bridge.clipboard_posted_fingerprint = String::from("a.txt:5");
    studio.bridge.paste_sending = true;
    let _ = update(&mut studio, Message::Tick);
    assert!(
        !pending(&studio).sending,
        "staged paste in flight defers the press"
    );
    studio.bridge.paste_sending = false;

    // The staged-paste poll alone also owns the chord: it may answer with a
    // press at any moment, so the frontmost press waits for it too.
    studio.bridge.paste_fetch_pending = true;
    let _ = update(&mut studio, Message::Tick);
    assert!(
        !pending(&studio).sending,
        "a staged-paste poll in flight defers the press"
    );
    studio.bridge.paste_fetch_pending = false;

    // By now a tick has sighted the publication and stamped it; the
    // press still waits out the agent's apply grace from that sighting.
    let _ = update(&mut studio, Message::Tick);
    assert!(
        pending(&studio).published_at.is_some(),
        "publication sighted"
    );
    assert!(!pending(&studio).sending, "apply grace has not elapsed yet");
    if let Some(p) = studio.bridge.frontmost_paste.as_mut() {
        p.published_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    }

    // Now the tick presses exactly once: `sending` latches, further
    // ticks do not re-press.
    let _ = update(&mut studio, Message::Tick);
    assert!(pending(&studio).sending);
    let _ = update(&mut studio, Message::Tick);
    assert!(studio.bridge.frontmost_paste.is_some());
    assert!(pending(&studio).sending);

    let _ = update(&mut studio, Message::FrontmostPastePressed(Ok(())));
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        studio
            .status
            .text
            .contains("Sent 1 file to the guest clipboard")
    );

    // And it stays pressed-once: later ticks find no pending.
    let _ = update(&mut studio, Message::Tick);
    assert!(studio.bridge.frontmost_paste.is_none());
}

#[test]
fn frontmost_send_times_out_when_the_capture_never_publishes() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());
    let _ = update(
        &mut studio,
        Message::FrontmostClipboardWritten(Ok((
            vec![std::path::PathBuf::from("incoming/a.txt")],
            String::from("a.txt:5"),
            None,
        ))),
    );
    assert!(studio.bridge.frontmost_paste.is_some());
    if let Some(pending) = studio.bridge.frontmost_paste.as_mut() {
        pending.started_at = std::time::Instant::now() - std::time::Duration::from_secs(4);
    }

    let _ = update(&mut studio, Message::Tick);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio
            .status
            .text
            .contains("never reached the guest clipboard"),
        "{}",
        studio.status.text
    );
}

#[test]
fn guest_bridge_runs_in_process_and_reports_health() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("18081");
    // The old implementation looked for reims-guest-bridge.exe beside the
    // launcher and silently did nothing when it was absent.
    let _task = start_bridge(&mut studio);
    assert!(studio.bridge.stop.is_some());
    assert!(studio.bridge.healthy);
    // The running bridge stamps the bootstrap secret for this VM, and the
    // UI helper only returns it for that VM.
    let (secret_vm, _secret) = studio
        .bridge
        .install_secret
        .clone()
        .expect("the running bridge exposes its install secret");
    assert_eq!(secret_vm, studio.vm.name);
    assert!(crate::bridge::bridge_install_secret(&studio).is_some());

    // A bridge that exits on its own (failed bind, server error) runs the
    // same session reset as a stop: the stamped install pair must not
    // outlive it and keep rendering a command for a dead bridge.
    let exit = crate::state::BridgeExit {
        session: studio.bridge.session.clone(),
        result: Err(String::from("bridge bind failed")),
    };
    let _ = update(&mut studio, Message::BridgeExited(exit));
    assert!(
        studio.bridge.install_secret.is_none(),
        "an exited bridge must not leave a rendered install secret"
    );
    assert!(studio.bridge.stop.is_none());
    assert!(!studio.bridge.healthy);

    // Restart so the explicit stop path below runs against a live session.
    let _task = start_bridge(&mut studio);
    assert!(studio.bridge.install_secret.is_some());
    stop_bridge(&mut studio);
    assert!(studio.bridge.stop.is_none());
    assert!(!studio.bridge.healthy);
    assert!(
        studio.bridge.install_secret.is_none(),
        "a stopped bridge must not leave a rendered install secret"
    );
}

#[test]
fn tick_restarts_an_exited_bridge_for_a_launched_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("18082");
    studio.stage = crate::Stage::Dashboard;
    studio.vm.launched = true;
    // Bridge is down (stop cleared, as after a failed bind at
    // adoption): a periodic tick must bring it back while the VM
    // stays launched.
    for _ in 0..24 {
        let _ = update(&mut studio, Message::Tick);
        if studio.bridge.stop.is_some() {
            break;
        }
    }
    assert!(
        studio.bridge.stop.is_some(),
        "tick restarted the exited bridge"
    );
    stop_bridge(&mut studio);
}

/// A host text post stamps the echo guards only once the bridge accepted
/// it: a failed post must leave them untouched so the next capture round
/// retries the same text instead of treating it as already synced.
#[test]
fn a_failed_host_text_post_is_retried() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // Text-only policy: the read takes the direct text decision, no typed
    // capture round in between.
    studio.form.clipboard = reims_core::prelude::ClipboardPolicy {
        sync_files: false,
        sync_images: false,
        ..reims_core::prelude::ClipboardPolicy::default()
    };
    studio.bridge.clipboard_local = String::from("old");
    studio.bridge.clipboard_remote = String::from("old");

    let task = update(
        &mut studio,
        Message::HostClipboardRead(Some(String::from("fresh"))),
    );
    assert!(task.units() > 0, "a changed text starts the post");
    assert_eq!(
        studio.bridge.clipboard_local, "old",
        "the post in flight is not stamped yet"
    );

    let _ = update(
        &mut studio,
        Message::ClipboardPosted(Err(String::from("bridge unreachable"))),
    );
    assert_eq!(
        studio.bridge.clipboard_local, "old",
        "a failed post leaves the echo guard so it retries"
    );
    assert_eq!(studio.bridge.clipboard_remote, "old");

    // The same host text is posted again (it still differs from both
    // guards), and only this success stamps them.
    let task = update(
        &mut studio,
        Message::HostClipboardRead(Some(String::from("fresh"))),
    );
    assert!(task.units() > 0, "the failed text is retried");
    let _ = update(
        &mut studio,
        Message::ClipboardPosted(Ok(String::from("fresh"))),
    );
    assert_eq!(studio.bridge.clipboard_local, "fresh");
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
}

/// A failed clipboard post delivered nothing, so the Windows capture
/// probe must forget the sequence it remembered at round start: the next
/// tick then retries the same clipboard content instead of waiting for
/// the next change (a transient bridge failure would otherwise lose the
/// paste). A successful post keeps the probe.
#[test]
fn a_failed_clipboard_post_forgets_the_probed_sequence() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // The text post contour.
    studio.bridge.clipboard_probe_sequence = 41;
    let _ = update(
        &mut studio,
        Message::ClipboardPosted(Err(String::from("bridge unreachable"))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 0,
        "a failed text post must be retried"
    );
    studio.bridge.clipboard_probe_sequence = 42;
    let _ = update(
        &mut studio,
        Message::ClipboardPosted(Ok(String::from("posted"))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 42,
        "a successful post keeps the probe"
    );
    // The typed (files/image) post contour.
    studio.bridge.clipboard_probe_sequence = 43;
    let _ = update(
        &mut studio,
        Message::TypedClipboardPosted(Err(String::from("bridge unreachable"))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 0,
        "a failed typed post must be retried"
    );
    studio.bridge.clipboard_probe_sequence = 44;
    let _ = update(
        &mut studio,
        Message::TypedClipboardPosted(Ok((String::from("a.txt:5"), 44))),
    );
    assert_eq!(
        studio.bridge.clipboard_probe_sequence, 44,
        "a successful typed post keeps the probe"
    );
}
