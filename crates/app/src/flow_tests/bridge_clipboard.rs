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
