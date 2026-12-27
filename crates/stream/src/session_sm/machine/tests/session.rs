use super::*;
use crate::session_sm::{
    DegradeReason, PauseReason, SessionEffect, SessionEvent, SessionPhase, SessionStatus,
    WakeReason,
};
use crate::types::{DisplayProfile, StreamView};

#[test]
fn live_disconnect_retries_and_resyncs_keeping_fresh_windows() {
    let mut sm = SessionMachine::new();
    start_to_live(&mut sm, 0);
    let fx = sm.on_event(SessionEvent::RfbDisconnected, 100);
    assert_eq!(
        fx,
        vec![
            SessionEffect::CloseRfb,
            SessionEffect::RetryAfter { ms: 250 }
        ]
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 350 }, 350);
    assert_eq!(fx, vec![SessionEffect::ConnectRfb { full: true }]);
    assert_eq!(*sm.phase(), SessionPhase::Connecting { attempt: 1 });
    let _ = sm.on_event(SessionEvent::RfbConnected, 350);
    let fx = sm.on_event(
        SessionEvent::RfbReady {
            width: 1920,
            height: 1080,
        },
        350,
    );
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetRequestsEnabled(true),
            SessionEffect::RequestFullRefresh,
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: false,
            fresh_windows: true,
        }
    );
    let fx = sm.on_event(SessionEvent::FullFrame { at_ms: 360 }, 360);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
}

#[test]
fn syncing_disconnect_preserves_sync_progress() {
    let mut sm = SessionMachine::new();
    start_to_syncing(&mut sm, 0);
    let _ = sm.on_event(SessionEvent::WindowsSnapshot { seq: 2, at_ms: 10 }, 10);
    let fx = sm.on_event(SessionEvent::RfbDisconnected, 20);
    assert_eq!(
        fx,
        vec![
            SessionEffect::CloseRfb,
            SessionEffect::RetryAfter { ms: 250 }
        ]
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 270 }, 270);
    assert_eq!(fx, vec![SessionEffect::ConnectRfb { full: true }]);
    let _ = sm.on_event(
        SessionEvent::RfbReady {
            width: 1280,
            height: 800,
        },
        270,
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: false,
            fresh_windows: true,
        }
    );
    let _ = sm.on_event(SessionEvent::FullFrame { at_ms: 280 }, 280);
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: true,
            fresh_windows: true,
        }
    );
    let fx = sm.on_event(SessionEvent::AquaSessionSeen { at_ms: 280 }, 280);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
}

#[test]
fn new_rfb_ready_while_live_restarts_sync_with_fresh_windows() {
    let mut sm = SessionMachine::new();
    start_to_live(&mut sm, 0);
    let fx = sm.on_event(
        SessionEvent::RfbReady {
            width: 1920,
            height: 1080,
        },
        10,
    );
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetRequestsEnabled(true),
            SessionEffect::RequestFullRefresh,
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: false,
            fresh_windows: true,
        }
    );
    let fx = sm.on_event(SessionEvent::FullFrame { at_ms: 20 }, 20);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
}

#[test]
fn windows_stale_from_live_notifies_once_and_recovers() {
    let mut sm = SessionMachine::new();
    start_to_live(&mut sm, 0);
    let fx = sm.on_event(SessionEvent::WindowsStale, 100);
    assert_eq!(fx, vec![SessionEffect::Notice { key: NOTICE_STALE }]);
    assert_eq!(
        *sm.phase(),
        SessionPhase::Degraded {
            reason: DegradeReason::WindowsStale
        }
    );
    assert_eq!(sm.status(), SessionStatus::StaleWindows);
    assert!(sm.on_event(SessionEvent::WindowsStale, 110).is_empty());
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 20_000 }, 20_000)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::WindowsFresh, 120);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice { key: NOTICE_FRESH },
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
}

#[test]
fn windows_stale_from_syncing_returns_to_syncing_or_live_by_flags() {
    let mut sm = SessionMachine::new();
    start_to_syncing(&mut sm, 0);
    let fx = sm.on_event(SessionEvent::WindowsStale, 10);
    assert_eq!(fx, vec![SessionEffect::Notice { key: NOTICE_STALE }]);
    let fx = sm.on_event(SessionEvent::WindowsSnapshot { seq: 4, at_ms: 20 }, 20);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice { key: NOTICE_FRESH },
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: false,
            fresh_windows: true,
        }
    );
    let _ = sm.on_event(SessionEvent::FullFrame { at_ms: 30 }, 30);
    let fx = sm.on_event(SessionEvent::AquaSessionSeen { at_ms: 30 }, 30);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);

    let mut other = SessionMachine::new();
    start_to_syncing(&mut other, 0);
    let _ = other.on_event(SessionEvent::FullFrame { at_ms: 0 }, 0);
    let _ = other.on_event(SessionEvent::AquaSessionSeen { at_ms: 0 }, 0);
    let _ = other.on_event(SessionEvent::WindowsStale, 10);
    let fx = other.on_event(SessionEvent::WindowsFresh, 20);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice { key: NOTICE_FRESH },
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*other.phase(), SessionPhase::Live);
}

#[test]
fn pause_wake_flow_requires_frames_and_newer_snapshot() {
    let mut sm = SessionMachine::new();
    start_to_live(&mut sm, 0);
    let fx = sm.on_event(
        SessionEvent::PauseRequested {
            reason: PauseReason::User,
        },
        100,
    );
    assert_eq!(
        fx,
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::SendQmpStop,
            SessionEffect::SetRequestsEnabled(false),
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Paused {
            reason: PauseReason::User
        }
    );
    assert_eq!(sm.status(), SessionStatus::Paused);
    let fx = sm.on_event(SessionEvent::Paused, 110);
    assert_eq!(fx, vec![SessionEffect::PublishSnapshot]);
    let fx = sm.on_event(
        SessionEvent::ViewChanged {
            view: StreamView::MacMode,
        },
        120,
    );
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetView(StreamView::MacMode),
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Paused {
            reason: PauseReason::User
        }
    );
    assert_eq!(sm.view(), StreamView::MacMode);
    let _ = sm.on_event(SessionEvent::WindowsSnapshot { seq: 6, at_ms: 150 }, 150);
    let fx = sm.on_event(SessionEvent::UserInput { at_ms: 200 }, 200);
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
    );
    assert_eq!(*sm.phase(), SessionPhase::Waking);
    assert_eq!(sm.status(), SessionStatus::Waking);
    assert!(
        sm.on_event(SessionEvent::FullFrame { at_ms: 210 }, 210)
            .is_empty()
    );
    assert!(
        sm.on_event(SessionEvent::WindowsSnapshot { seq: 5, at_ms: 215 }, 215)
            .is_empty()
    );
    assert_eq!(*sm.phase(), SessionPhase::Waking);
    let fx = sm.on_event(SessionEvent::WindowsSnapshot { seq: 7, at_ms: 220 }, 220);
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetRequestsEnabled(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);

    let mut resumed = SessionMachine::new();
    start_to_paused(&mut resumed, 0, PauseReason::Idle);
    let fx = resumed.on_event(
        SessionEvent::WakeRequested {
            reason: WakeReason::Tray,
        },
        300,
    );
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
    );
    let fx = resumed.on_event(SessionEvent::Resumed, 310);
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetRequestsEnabled(true),
            SessionEffect::RequestFullRefresh,
        ]
    );
    assert!(resumed.on_event(SessionEvent::Resumed, 311).is_empty());
    assert!(
        resumed
            .on_event(SessionEvent::FullFrame { at_ms: 320 }, 320)
            .is_empty()
    );
    assert!(
        resumed
            .on_event(SessionEvent::WindowsSnapshot { seq: 5, at_ms: 330 }, 330)
            .is_empty()
    );
    let fx = resumed.on_event(SessionEvent::WindowsSnapshot { seq: 6, at_ms: 340 }, 340);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*resumed.phase(), SessionPhase::Live);
}

#[test]
fn waking_completes_on_fresh_feed_signal_and_full_frame_without_newer_snapshot() {
    let mut sm = SessionMachine::new();
    start_to_live(&mut sm, 0);
    let _ = sm.on_event(
        SessionEvent::PauseRequested {
            reason: PauseReason::User,
        },
        100,
    );
    // A feed message while paused does not carry over into the wake.
    let _ = sm.on_event(SessionEvent::AquaSessionSeen { at_ms: 150 }, 150);
    let fx = sm.on_event(
        SessionEvent::WakeRequested {
            reason: WakeReason::Tray,
        },
        200,
    );
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock]
    );
    let fx = sm.on_event(SessionEvent::Resumed, 210);
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetRequestsEnabled(true),
            SessionEffect::RequestFullRefresh,
        ]
    );
    // Full frame alone is not enough, and the old snapshot sequence does not
    // count as fresh.
    assert!(
        sm.on_event(SessionEvent::FullFrame { at_ms: 220 }, 220)
            .is_empty()
    );
    assert!(
        sm.on_event(SessionEvent::WindowsSnapshot { seq: 5, at_ms: 230 }, 230)
            .is_empty()
    );
    assert_eq!(*sm.phase(), SessionPhase::Waking);
    // A fresh window-feed heartbeat after wake completes together with the
    // full frame.
    let fx = sm.on_event(SessionEvent::AquaSessionSeen { at_ms: 240 }, 240);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
    assert_eq!(sm.status(), SessionStatus::Connected);

    // Mirror order: fresh heartbeat first, full frame second.
    let mut other = SessionMachine::new();
    start_to_live(&mut other, 0);
    let _ = other.on_event(
        SessionEvent::PauseRequested {
            reason: PauseReason::User,
        },
        100,
    );
    let _ = other.on_event(
        SessionEvent::WakeRequested {
            reason: WakeReason::Tray,
        },
        200,
    );
    let _ = other.on_event(SessionEvent::Resumed, 210);
    assert!(
        other
            .on_event(SessionEvent::AquaSessionSeen { at_ms: 220 }, 220)
            .is_empty()
    );
    assert_eq!(*other.phase(), SessionPhase::Waking);
    let fx = other.on_event(SessionEvent::FullFrame { at_ms: 230 }, 230);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*other.phase(), SessionPhase::Live);
}

#[test]
fn paused_job_started_wakes_and_view_switch_wake_reason_is_explicit() {
    let mut sm = SessionMachine::new();
    start_to_paused(&mut sm, 0, PauseReason::Idle);
    let fx = sm.on_event(SessionEvent::JobStarted { id: 7 }, 10);
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
    );
    assert_eq!(*sm.phase(), SessionPhase::Waking);

    let mut other = SessionMachine::new();
    start_to_paused(&mut other, 0, PauseReason::User);
    let fx = other.on_event(
        SessionEvent::WakeRequested {
            reason: WakeReason::ViewSwitch,
        },
        10,
    );
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
    );
    assert_eq!(*other.phase(), SessionPhase::Waking);
}

#[test]
fn waking_timeout_retries_twice_then_fails() {
    let mut sm = SessionMachine::new();
    start_to_paused(&mut sm, 0, PauseReason::User);
    let _ = sm.on_event(
        SessionEvent::WakeRequested {
            reason: WakeReason::Tray,
        },
        1_000,
    );
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 2_999 }, 2_999)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 3_000 }, 3_000);
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
    );
    assert_eq!(*sm.phase(), SessionPhase::Waking);
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 4_999 }, 4_999)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 5_000 }, 5_000);
    assert_eq!(
        fx,
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
    );
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 6_999 }, 6_999)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 7_000 }, 7_000);
    assert!(fx.is_empty());
    assert_eq!(
        *sm.phase(),
        SessionPhase::Failed {
            reason: FailureReason::Timeout
        }
    );
    assert_eq!(sm.status(), SessionStatus::Failed);

    let mut resumed = SessionMachine::new();
    start_to_paused(&mut resumed, 0, PauseReason::User);
    let _ = resumed.on_event(
        SessionEvent::WakeRequested {
            reason: WakeReason::Input,
        },
        0,
    );
    let _ = resumed.on_event(SessionEvent::Resumed, 100);
    assert_eq!(
        resumed.on_event(SessionEvent::Tick { now_ms: 2_000 }, 2_000),
        vec![SessionEffect::RequestFullRefresh]
    );
    assert_eq!(
        resumed.on_event(SessionEvent::Tick { now_ms: 4_000 }, 4_000),
        vec![SessionEffect::RequestFullRefresh]
    );
    let _ = resumed.on_event(SessionEvent::Tick { now_ms: 6_000 }, 6_000);
    assert_eq!(
        *resumed.phase(),
        SessionPhase::Failed {
            reason: FailureReason::Timeout
        }
    );
}

#[test]
fn hibernate_flow_from_live_and_paused() {
    let mut sm = SessionMachine::new();
    start_to_live(&mut sm, 0);
    let fx = sm.on_event(SessionEvent::HibernateRequested, 10);
    assert_eq!(
        fx,
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::SendQmpStop,
            SessionEffect::RequestHibernate,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Hibernating { percent: None });
    assert_eq!(sm.status(), SessionStatus::Hibernating);
    assert!(
        sm.on_event(SessionEvent::HibernateProgress { percent: Some(40) }, 20)
            .is_empty()
    );
    assert_eq!(*sm.phase(), SessionPhase::Hibernating { percent: Some(40) });
    let fx = sm.on_event(SessionEvent::Hibernated, 30);
    assert_eq!(
        fx,
        vec![
            SessionEffect::CloseRfb,
            SessionEffect::ShowSurfaces(false),
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Hibernated);
    assert_eq!(sm.status(), SessionStatus::Hibernated);
    let fx = sm.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: true,
        },
        40,
    );
    assert_eq!(
        fx,
        vec![SessionEffect::LaunchEngine {
            profile: DisplayProfile::Stream
        }]
    );
    assert_eq!(*sm.phase(), SessionPhase::Starting);

    let mut paused = SessionMachine::new();
    start_to_paused(&mut paused, 0, PauseReason::Idle);
    let fx = paused.on_event(SessionEvent::HibernateRequested, 10);
    assert_eq!(
        fx,
        vec![SessionEffect::FlushInputs, SessionEffect::RequestHibernate,]
    );
    let fx = paused.on_event(
        SessionEvent::HibernateFailed {
            reason: "migration failed".to_owned(),
        },
        20,
    );
    assert_eq!(fx, vec![SessionEffect::PublishSnapshot]);
    assert_eq!(
        *paused.phase(),
        SessionPhase::Paused {
            reason: PauseReason::Idle
        }
    );
}
