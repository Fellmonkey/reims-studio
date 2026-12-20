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
use reims_core::prelude::{ClipboardPolicy, VmConfig};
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
    // Unchanged answer then posts the text and stamps both markers.
    let _ = update(
        &mut studio,
        Message::HostClipboardRead(Some(String::from("fresh"))),
    );
    let _ = update(
        &mut studio,
        Message::HostTypedClipboard(crate::bridge::HostTypedCapture::Unchanged(1)),
    );
    assert_eq!(studio.bridge.clipboard_local, "fresh");
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
    let _ = update(&mut studio, Message::ClipboardPosted(Ok(())));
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

/// A payload that is the host's own echo is acked by the longpoll worker
/// and answered as `Unchanged { id }`. The handler must move the longpoll
/// `since` past it: restarting at the same id re-reads the same payload,
/// acks it again and spins (live: hundreds of acks per second until the
/// Windows ephemeral ports ran out and the bridge looked intermittently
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
        "an acked echo must not be read again by the next longpoll"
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

    // The handler is the host-apply step (its OS clipboard write is a
    // task, dropped unrun in tests).
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_guest_pending = true;
    let _ = update(&mut studio, Message::GuestTypedClipboard(Ok(outcome)));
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
            &|| Some(delivery_target.clone()),
            "",
            0,
            &reims_core::prelude::ClipboardPolicy {
                sync_files: true,
                ..reims_core::prelude::ClipboardPolicy::default()
            },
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
                crate::bridge::FilesDelivery::Folder(vec![target.join("g2h.txt")])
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
            &|| Some(delivery_target.clone()),
            "",
            0,
            &reims_core::prelude::ClipboardPolicy {
                sync_files: true,
                ..reims_core::prelude::ClipboardPolicy::default()
            },
        )
    })
    .await
    .expect("host task")
    .expect("host typed clipboard");
    match outcome {
        crate::bridge::GuestTypedClipboard::Files { delivery, .. } => {
            assert_eq!(
                delivery,
                crate::bridge::FilesDelivery::Folder(vec![target.join("big.bin")])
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
    stop_bridge(&mut studio);
    assert!(studio.bridge.stop.is_none());
    assert!(!studio.bridge.healthy);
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
    let _ = update(&mut studio, Message::ClipboardPosted(Ok(())));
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
        crate::bridge::post_clipboard(port, BRIDGE_TOKEN, text, crate::i18n::Locale::ENGLISH)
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

/// The last payload id the host acknowledged to the bridge.
async fn bridge_ack(port: u16) -> u64 {
    bridge_get(port, "/clipboard/ack")
        .await
        .trim()
        .parse()
        .expect("ack id")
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
/// suppress (no OS write, ids advance), the ack records the consumed id so
/// the next poll does not re-offer it, and a guest-origin post then yields
/// a real host write task with the guards updated.
#[tokio::test]
async fn clipboard_loop_round_trips_through_a_real_bridge() {
    let directory = tempfile::tempdir().expect("temp dir");
    let policy = ClipboardPolicy::default();
    let (port, server) = spawn_in_process_bridge(directory.path(), policy).await;
    let mut studio = bridge_ready_studio(directory.path(), port, policy);

    // The host text decision stamps both markers when it posts. Tests never
    // run iced tasks, so its task is dropped and the post its worker would
    // perform is driven below.
    let host_post = update(
        &mut studio,
        Message::HostClipboardRead(Some(String::from("host text"))),
    );
    assert!(host_post.units() > 0, "changed host text posts");
    assert_eq!(studio.bridge.clipboard_local, "host text");
    assert_eq!(studio.bridge.clipboard_remote, "host text");
    drop(host_post);

    // Host -> bridge: the post is served back by the plaintext GET.
    post_host_text(port, "host text").await;
    assert_eq!(bridge_get(port, "/clipboard").await, "host text");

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

    // The ack is the cursor the guest advances on: the consumed id is
    // recorded, so a poll from it has nothing to re-offer. A broken ack
    // leaves the cursor at 0 and that same poll re-offers id 1.
    let ack = bridge_ack(port).await;
    assert_eq!(ack, 1, "the host's ack reached the bridge");
    assert_eq!(
        bridge_poll_id(port, ack).await,
        Err(304),
        "an acked id is not re-offered"
    );

    // Guest -> host: a guest-origin post is the next payload...
    post_guest_text(port, "guest text").await;
    let crate::bridge::GuestTypedClipboard::Text { id, text } =
        poll_guest_text(directory.path(), port, 1, policy).await
    else {
        panic!("the guest's text comes back as text");
    };
    assert_eq!((id, text.as_str()), (2, "guest text"));
    // ...and applying it is a real OS write task with the guards updated.
    let applied = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text { id, text })),
    );
    assert!(
        applied.units() > 0,
        "new guest text writes the host clipboard"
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
