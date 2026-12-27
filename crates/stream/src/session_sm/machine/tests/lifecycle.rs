use super::*;
use crate::session_sm::{
    DegradeReason, FailureReason, PauseReason, SessionEffect, SessionEvent, SessionPhase,
    SessionStatus,
};
use crate::types::StreamView;

#[test]
fn defaults_and_status_mapping() {
    let mut sm = SessionMachine::new();
    assert_eq!(*sm.phase(), SessionPhase::Stopped);
    assert_eq!(sm.status(), SessionStatus::Stopped);
    assert_eq!(sm.view(), StreamView::AppWindows);
    assert_eq!(
        SessionMachine::default().phase(),
        SessionMachine::new().phase()
    );
    let cases = [
        (SessionPhase::Stopped, SessionStatus::Stopped),
        (SessionPhase::Starting, SessionStatus::Connecting),
        (
            SessionPhase::Connecting { attempt: 2 },
            SessionStatus::Connecting,
        ),
        (
            SessionPhase::Syncing {
                full_frame: true,
                fresh_windows: false,
            },
            SessionStatus::Connecting,
        ),
        (SessionPhase::Live, SessionStatus::Connected),
        (
            SessionPhase::Degraded {
                reason: DegradeReason::RfbDisconnected,
            },
            SessionStatus::Reconnecting,
        ),
        (
            SessionPhase::Degraded {
                reason: DegradeReason::WindowsStale,
            },
            SessionStatus::StaleWindows,
        ),
        (
            SessionPhase::Degraded {
                reason: DegradeReason::NoAquaSession,
            },
            SessionStatus::WaitingForLogin,
        ),
        (
            SessionPhase::Paused {
                reason: PauseReason::Idle,
            },
            SessionStatus::Paused,
        ),
        (SessionPhase::Waking, SessionStatus::Waking),
        (
            SessionPhase::Hibernating { percent: Some(50) },
            SessionStatus::Hibernating,
        ),
        (SessionPhase::Hibernated, SessionStatus::Hibernated),
        (SessionPhase::Stopping, SessionStatus::Stopping),
        (
            SessionPhase::Failed {
                reason: FailureReason::RfbAuth,
            },
            SessionStatus::Failed,
        ),
    ];
    for (phase, status) in cases {
        sm.phase = phase;
        assert_eq!(sm.status(), status, "{phase:?}");
    }
    assert_eq!(sm.view(), StreamView::AppWindows);
}

#[test]
fn starting_handshake_accepts_both_orders() {
    let mut first = SessionMachine::new();
    assert_eq!(
        first.on_event(
            SessionEvent::StartStream {
                resume_from_hibernate: false
            },
            0
        ),
        vec![SessionEffect::LaunchEngine {
            profile: DisplayProfile::Stream
        }]
    );
    assert!(
        first
            .on_event(
                SessionEvent::StartStream {
                    resume_from_hibernate: true
                },
                0
            )
            .is_empty()
    );
    assert_eq!(
        first.on_event(SessionEvent::QmpReady, 0),
        vec![SessionEffect::InstallVncPassword]
    );
    assert!(first.on_event(SessionEvent::QmpReady, 0).is_empty());
    assert!(first.on_event(SessionEvent::VncListenerReady, 0).is_empty());
    assert_eq!(*first.phase(), SessionPhase::Starting);
    assert_eq!(
        first.on_event(SessionEvent::PasswordInstalled, 0),
        vec![SessionEffect::ConnectRfb { full: true }]
    );
    assert_eq!(*first.phase(), SessionPhase::Connecting { attempt: 0 });

    let mut second = SessionMachine::new();
    let _ = second.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let _ = second.on_event(SessionEvent::QmpReady, 0);
    assert!(
        second
            .on_event(SessionEvent::PasswordInstalled, 0)
            .is_empty()
    );
    assert_eq!(
        second.on_event(SessionEvent::VncListenerReady, 0),
        vec![SessionEffect::ConnectRfb { full: true }]
    );
}

#[test]
fn starting_rfb_failures_are_terminal() {
    let mut sm = SessionMachine::new();
    let _ = sm.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let fx = sm.on_event(
        SessionEvent::RfbFailed {
            reason: FailureReason::RfbAuth,
        },
        0,
    );
    assert!(fx.is_empty());
    assert_eq!(
        *sm.phase(),
        SessionPhase::Failed {
            reason: FailureReason::VncConnect
        }
    );
    assert_eq!(sm.status(), SessionStatus::Failed);

    let mut mismatch = SessionMachine::new();
    let _ = mismatch.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: true,
        },
        0,
    );
    let _ = mismatch.on_event(
        SessionEvent::RfbFailed {
            reason: FailureReason::ResumeProfileMismatch,
        },
        0,
    );
    assert_eq!(
        *mismatch.phase(),
        SessionPhase::Failed {
            reason: FailureReason::ResumeProfileMismatch
        }
    );

    let mut disconnected = SessionMachine::new();
    let _ = disconnected.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let _ = disconnected.on_event(SessionEvent::RfbDisconnected, 0);
    assert_eq!(
        *disconnected.phase(),
        SessionPhase::Failed {
            reason: FailureReason::VncConnect
        }
    );
}

#[test]
fn connecting_backoff_grows_caps_and_retries_on_tick() {
    let mut sm = SessionMachine::new();
    start_to_syncing_before_ready(&mut sm);
    let mut now = 1_000;
    let fx = sm.on_event(SessionEvent::RfbDisconnected, now);
    assert_eq!(
        fx,
        vec![
            SessionEffect::CloseRfb,
            SessionEffect::RetryAfter { ms: 250 }
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Degraded {
            reason: DegradeReason::RfbDisconnected
        }
    );
    assert_eq!(sm.status(), SessionStatus::Reconnecting);
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: now + 249 }, now + 249)
            .is_empty()
    );
    now += 250;
    assert_eq!(
        sm.on_event(SessionEvent::Tick { now_ms: now }, now),
        vec![SessionEffect::ConnectRfb { full: true }]
    );
    assert_eq!(*sm.phase(), SessionPhase::Connecting { attempt: 1 });
    let expected = [(500, 2), (1_000, 3), (2_000, 4), (2_000, 5)];
    for (delay, attempt) in expected {
        let fx = sm.on_event(
            SessionEvent::RfbFailed {
                reason: FailureReason::Timeout,
            },
            now,
        );
        assert_eq!(
            fx,
            vec![
                SessionEffect::CloseRfb,
                SessionEffect::RetryAfter { ms: delay }
            ]
        );
        assert!(
            sm.on_event(
                SessionEvent::Tick {
                    now_ms: now + u64::from(delay) - 1
                },
                now + u64::from(delay) - 1
            )
            .is_empty()
        );
        now += u64::from(delay);
        let fx = sm.on_event(SessionEvent::Tick { now_ms: now }, now);
        assert_eq!(fx, vec![SessionEffect::ConnectRfb { full: true }]);
        assert_eq!(*sm.phase(), SessionPhase::Connecting { attempt });
    }
}

fn start_to_syncing_before_ready(sm: &mut SessionMachine) {
    let _ = sm.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let _ = sm.on_event(SessionEvent::QmpReady, 0);
    let _ = sm.on_event(SessionEvent::PasswordInstalled, 0);
    let _ = sm.on_event(SessionEvent::VncListenerReady, 0);
    let _ = sm.on_event(SessionEvent::RfbConnected, 0);
    assert_eq!(*sm.phase(), SessionPhase::Connecting { attempt: 0 });
}

#[test]
fn connecting_auth_and_protocol_failures_are_terminal() {
    for reason in [FailureReason::RfbAuth, FailureReason::RfbProtocol] {
        let mut sm = SessionMachine::new();
        start_to_syncing_before_ready(&mut sm);
        let fx = sm.on_event(SessionEvent::RfbFailed { reason }, 50);
        assert_eq!(fx, vec![SessionEffect::CloseRfb]);
        assert_eq!(*sm.phase(), SessionPhase::Failed { reason });
        assert_eq!(sm.status(), SessionStatus::Failed);
        assert!(
            sm.on_event(SessionEvent::Tick { now_ms: 10_000 }, 10_000)
                .is_empty()
        );
    }
}

#[test]
fn syncing_no_aqua_timeout_and_recovery_in_both_orders() {
    let mut sm = SessionMachine::new();
    start_to_syncing(&mut sm, 1_000);
    let _ = sm.on_event(SessionEvent::FullFrame { at_ms: 1_000 }, 1_000);
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 15_999 }, 15_999)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 16_000 }, 16_000);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice {
                key: NOTICE_NO_AQUA
            },
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Degraded {
            reason: DegradeReason::NoAquaSession
        }
    );
    assert_eq!(sm.status(), SessionStatus::WaitingForLogin);
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 90_000 }, 90_000)
            .is_empty()
    );
    assert!(
        sm.on_event(
            SessionEvent::WindowsSnapshot {
                seq: 1,
                at_ms: 20_000
            },
            20_000
        )
        .is_empty()
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Degraded {
            reason: DegradeReason::NoAquaSession
        }
    );
    let fx = sm.on_event(SessionEvent::AquaSessionSeen { at_ms: 20_000 }, 20_000);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice {
                key: NOTICE_AQUA_READY
            },
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);

    let mut other = SessionMachine::new();
    start_to_syncing(&mut other, 0);
    let _ = other.on_event(SessionEvent::FullFrame { at_ms: 0 }, 0);
    let fx = other.on_event(SessionEvent::Tick { now_ms: 15_000 }, 15_000);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice {
                key: NOTICE_NO_AQUA
            },
            SessionEffect::PublishSnapshot,
        ]
    );
    let fx = other.on_event(SessionEvent::AquaSessionSeen { at_ms: 16_000 }, 16_000);
    assert_eq!(
        fx,
        vec![SessionEffect::Notice {
            key: NOTICE_AQUA_READY
        }]
    );
    assert_eq!(
        *other.phase(),
        SessionPhase::Syncing {
            full_frame: true,
            fresh_windows: false,
        }
    );
    let fx = other.on_event(
        SessionEvent::WindowsSnapshot {
            seq: 2,
            at_ms: 16_000,
        },
        16_000,
    );
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*other.phase(), SessionPhase::Live);
}

#[test]
fn syncing_no_aqua_timer_starts_from_first_snapshot_too() {
    let mut sm = SessionMachine::new();
    start_to_syncing(&mut sm, 0);
    let _ = sm.on_event(SessionEvent::WindowsSnapshot { seq: 1, at_ms: 100 }, 100);
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: false,
            fresh_windows: true,
        }
    );
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 15_099 }, 15_099)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 15_100 }, 15_100);
    assert_eq!(
        fx,
        vec![
            SessionEffect::Notice {
                key: NOTICE_NO_AQUA
            },
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Degraded {
            reason: DegradeReason::NoAquaSession
        }
    );
}

#[test]
fn aqua_seen_within_deadline_cancels_timeout() {
    let mut sm = SessionMachine::new();
    start_to_syncing(&mut sm, 0);
    let _ = sm.on_event(SessionEvent::FullFrame { at_ms: 0 }, 0);
    assert!(
        sm.on_event(SessionEvent::AquaSessionSeen { at_ms: 5_000 }, 5_000)
            .is_empty()
    );
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 50_000 }, 50_000)
            .is_empty()
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: true,
            fresh_windows: false,
        }
    );
    let _ = sm.on_event(
        SessionEvent::WindowsSnapshot {
            seq: 3,
            at_ms: 50_000,
        },
        50_000,
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
}
