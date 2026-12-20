//! Channel-switch and stale-result tests for the launcher self-update.
//!
//! A sibling file (declared `#[cfg(test)] mod autoupdate_tests;` in
//! `update.rs`) keeps `tests.rs` inside its architecture line ratchet.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::test_support::boot_with_root;
use crate::update_check::{BOOT_CHECK_DELAY, UpdateCandidate, UpdateChannel, UpdateState};
use crate::{Message, update};

fn candidate(version: &str) -> UpdateCandidate {
    UpdateCandidate {
        version: version.to_owned(),
        asset_name: String::from("reims-studio-windows-x64.exe"),
        asset_url: String::from("https://example.invalid/update.exe"),
        asset_size: 42,
        checksum_url: Some(String::from("https://example.invalid/SHA256SUMS")),
    }
}

/// Switching channels while a verified download is `Ready` must not leave
/// that download blocking the new channel's check: the ready build belongs
/// to the old channel, so it is discarded (the cached file stays on disk)
/// and the re-armed check actually runs.
#[test]
fn switching_channel_while_ready_discards_it_and_the_new_check_runs() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.update.state = UpdateState::Ready {
        candidate: candidate("1.0.0"),
        path: PathBuf::from("cache/update/reims-studio-windows-x64.exe"),
    };
    studio.update.card_open = true;
    studio.update.last_check = Some(Instant::now());

    let _ = update(&mut studio, Message::SetUpdateChannel(UpdateChannel::Alpha));
    assert_eq!(studio.update.channel, UpdateChannel::Alpha);
    assert!(studio.update.last_check.is_none(), "the check is re-armed");
    assert_eq!(
        studio.update.state,
        UpdateState::Idle,
        "the previous channel's verified download is discarded"
    );
    assert!(!studio.update.card_open);
    let log = studio.logs.page(0, 256);
    assert!(log.contains("1.0.0"), "the discard is logged: {log}");

    // The re-armed check is not dead: an Idle state passes the gate, so the
    // next due tick starts a check for the new channel.
    studio.booted_at = Instant::now() - (BOOT_CHECK_DELAY + Duration::from_secs(1));
    let _ = update(&mut studio, Message::Tick);
    assert!(studio.update.check_pending, "the new channel is checked");
    assert!(studio.update.last_check.is_some());
}

/// Turning autoupdate off while a check is in flight must ignore its result:
/// it may still offer a release from the channel the user just left, and the
/// pending flag is cleared either way.
#[test]
fn a_check_result_after_autoupdate_off_is_ignored() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.update.autoupdate);
    studio.update.check_pending = true;

    let _ = update(&mut studio, Message::SetAutoUpdate(false));
    let channel = studio.update.channel;
    let _ = update(
        &mut studio,
        Message::UpdateCheckFinished {
            channel,
            result: Ok(Some(candidate("9.9.9"))),
        },
    );
    assert_eq!(
        studio.update.state,
        UpdateState::Idle,
        "a result arriving after the kill-switch must not re-offer an update"
    );
    assert!(!studio.update.check_pending);
}

/// A `Ready` download that vanished before Install must keep the candidate
/// and the error card: the retry button is the only way back to a working
/// install, and a failure that silently returned to `Idle` would look like
/// the update never happened. (Whether the handler also schedules `Exit` is
/// not observable here: this iced reports `Task::done` as zero units.)
#[test]
fn a_failed_install_keeps_the_candidate_visible() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let candidate = candidate("1.0.0");
    studio.update.state = UpdateState::Ready {
        candidate: candidate.clone(),
        path: directory.path().join("missing-update.exe"),
    };

    let _ = update(&mut studio, Message::InstallUpdate);
    match &studio.update.state {
        UpdateState::Failed {
            candidate: kept, ..
        } => assert_eq!(kept.as_ref(), Some(&candidate)),
        other => panic!("the failed install must keep the candidate, got {other:?}"),
    }
    assert!(studio.update.card_open, "the failure stays visible");
}
