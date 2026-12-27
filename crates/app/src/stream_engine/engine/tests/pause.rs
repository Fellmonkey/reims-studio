//! Pause and resume flow tests.

use std::time::Duration;

use reims_platform::present::PresentEvent;
use reims_stream::input::{HostInputEvent, HostKey};
use reims_stream::session_sm::{PauseReason, SessionStatus, WakeReason};
use reims_stream::types::StreamView;

use super::harness::{FakeRfbAuth, Rig, default_snapshot, demo_surface, wait_until};
use crate::stream_engine::engine::{EngineEffect, WindowUpdate};

const T: Duration = Duration::from_secs(5);

#[test]
fn pause_sends_qmp_stop_disables_rfb_requests_and_resume_cont_full_refresh() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(
        rig.backend
            .wait_present(T, |plan| super::harness::placements_with_surface(
                plan,
                demo_surface()
            ))
            .is_some()
    );
    assert!(wait_until(T, || rig.rfb.full_requests() >= 1));
    assert!(wait_until(T, || rig.rfb.incremental_requests() >= 1));

    assert!(rig.engine.pause(PauseReason::User));
    assert!(
        rig.qmp.wait_for_command(T, "stop", 1),
        "QMP stop must be sent"
    );
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Paused)
            .is_some(),
        "paused snapshot"
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::PauseRequested {
                reason: PauseReason::User
            }
        ))
        .is_some(),
        "pause effect"
    );
    // Allow the RFB I/O thread to apply SetRequestsEnabled(false) and let an
    // in-flight update complete: no new request may be sent while paused.
    std::thread::sleep(Duration::from_millis(350));
    let full_before = rig.rfb.full_requests();
    let incremental_before = rig.rfb.incremental_requests();
    rig.rfb.queue_update(0, 0, 8, 8, 0x33);
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(
        rig.rfb.full_requests(),
        full_before,
        "no full request while paused"
    );
    assert_eq!(
        rig.rfb.incremental_requests(),
        incremental_before,
        "no incremental request while paused"
    );

    assert!(rig.engine.resume(WakeReason::Tray));
    assert!(
        rig.qmp.wait_for_command(T, "cont", 1),
        "QMP cont must be sent"
    );
    assert!(
        wait_until(T, || rig.rfb.full_requests() > full_before),
        "resume requests a full refresh"
    );
    rig.windows.send_snapshot(default_snapshot(2));
    let live = rig
        .wait_snapshot(T, |snapshot| {
            snapshot.status == SessionStatus::Connected
                && snapshot.view == Some(StreamView::AppWindows)
        })
        .expect("resumed live snapshot");
    assert_eq!(live.width, 64);
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "wake resync complete"
    );
    rig.shutdown();
}

#[test]
fn input_while_paused_wakes_and_is_delivered_after_live() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(
        rig.backend
            .wait_present(T, |plan| super::harness::placements_with_surface(
                plan,
                demo_surface()
            ))
            .is_some()
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "initial resync complete"
    );
    assert!(rig.engine.pause(PauseReason::User));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Paused)
            .is_some()
    );
    assert!(rig.qmp.wait_for_command(T, "stop", 1));
    let key_down = serde_json::json!({
        "type": "key",
        "data": { "down": true, "key": { "type": "qcode", "data": "a" } },
    });
    assert!(
        rig.backend
            .send_event(PresentEvent::Input(HostInputEvent::Key {
                surface: demo_surface(),
                key: HostKey::A,
                down: true,
                repeat: false,
                text: Some('a'),
            }))
    );
    assert!(
        rig.qmp.wait_for_command(T, "cont", 1),
        "input while paused wakes the guest"
    );
    std::thread::sleep(Duration::from_millis(50));
    rig.rfb.queue_update(0, 0, 4, 4, 0x55);
    let delivered_while_waking = rig
        .qmp
        .commands_named("input-send-event")
        .iter()
        .any(|command| {
            command
                .pointer("/arguments/events")
                .and_then(|events| events.as_array())
                .is_some_and(|events| events.iter().any(|event| event == &key_down))
        });
    assert!(!delivered_while_waking, "input stays buffered until Live");
    rig.windows.send_snapshot(default_snapshot(2));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "wake resync complete"
    );
    assert!(
        wait_until(T, || {
            rig.qmp
                .commands_named("input-send-event")
                .iter()
                .any(|command| {
                    command
                        .pointer("/arguments/events")
                        .and_then(|events| events.as_array())
                        .is_some_and(|events| events.iter().any(|event| event == &key_down))
                })
        }),
        "buffered input is delivered after Live"
    );
    rig.shutdown();
}

#[test]
fn resume_completes_with_heartbeat_and_forced_full_refresh_without_stale_update() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(
        rig.backend
            .wait_present(T, |plan| super::harness::placements_with_surface(
                plan,
                demo_surface()
            ))
            .is_some()
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "initial resync complete"
    );
    assert!(wait_until(T, || rig.rfb.full_requests() >= 1));
    assert!(wait_until(T, || rig.rfb.incremental_requests() >= 1));
    assert!(rig.engine.pause(PauseReason::User));
    assert!(rig.qmp.wait_for_command(T, "stop", 1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Paused)
            .is_some()
    );
    // Let the RFB thread apply SetRequestsEnabled(false). The pre-pause
    // incremental request stays unanswered (no update is queued).
    std::thread::sleep(Duration::from_millis(350));
    let full_before = rig.rfb.full_requests();
    assert!(rig.engine.resume(WakeReason::Tray));
    assert!(rig.qmp.wait_for_command(T, "cont", 1));
    // The guest feed is alive but only sends a heartbeat: the snapshot seq
    // does not advance.
    assert!(rig.windows.send(WindowUpdate {
        revision: 0,
        snapshot: None,
        snapshot_changed: false,
        event: None,
    }));
    assert!(
        wait_until(T, || rig.rfb.full_requests() > full_before),
        "resume must force a full request despite the stale in-flight request"
    );
    let live = rig
        .wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
        .expect("live after heartbeat resume");
    assert_eq!(live.failure, None);
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "resume resync complete"
    );
    rig.shutdown();
}
