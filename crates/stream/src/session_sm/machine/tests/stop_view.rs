use super::*;
use crate::session_sm::{
    DegradeReason, FailureReason, PauseReason, SessionEffect, SessionEvent, SessionPhase,
    SessionStatus, WakeReason,
};
use crate::types::{DisplayProfile, StreamView};

#[test]
fn stop_flow_from_active_phases() {
    let mut live = SessionMachine::new();
    start_to_live(&mut live, 0);
    let fx = live.on_event(SessionEvent::StopRequested, 10);
    assert_eq!(
        fx,
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::CloseRfb,
            SessionEffect::StopEngine,
        ]
    );
    assert_eq!(*live.phase(), SessionPhase::Stopping);
    assert_eq!(live.status(), SessionStatus::Stopping);
    let fx = live.on_event(SessionEvent::Stopped, 20);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(false),
            SessionEffect::SetRequestsEnabled(false),
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*live.phase(), SessionPhase::Stopped);
    assert_eq!(live.status(), SessionStatus::Stopped);

    for mut sm in [
        {
            let mut sm = SessionMachine::new();
            start_to_paused(&mut sm, 0, PauseReason::User);
            sm
        },
        {
            let mut sm = SessionMachine::new();
            start_to_live(&mut sm, 0);
            let _ = sm.on_event(SessionEvent::WindowsStale, 1);
            sm
        },
        {
            let mut sm = SessionMachine::new();
            start_to_paused(&mut sm, 0, PauseReason::User);
            let _ = sm.on_event(SessionEvent::JobStarted { id: 1 }, 1);
            sm
        },
        {
            let mut sm = SessionMachine::new();
            start_to_syncing(&mut sm, 0);
            sm
        },
    ] {
        let fx = sm.on_event(SessionEvent::StopRequested, 2);
        assert_eq!(
            fx,
            vec![
                SessionEffect::FlushInputs,
                SessionEffect::CloseRfb,
                SessionEffect::StopEngine,
            ]
        );
        assert_eq!(*sm.phase(), SessionPhase::Stopping);
        let _ = sm.on_event(SessionEvent::Stopped, 3);
        assert_eq!(*sm.phase(), SessionPhase::Stopped);
    }

    let mut hibernating = SessionMachine::new();
    start_to_live(&mut hibernating, 0);
    let _ = hibernating.on_event(SessionEvent::HibernateRequested, 1);
    let fx = hibernating.on_event(SessionEvent::StopRequested, 2);
    assert_eq!(
        fx,
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::CloseRfb,
            SessionEffect::CancelHibernate,
            SessionEffect::StopEngine,
        ]
    );
    assert_eq!(*hibernating.phase(), SessionPhase::Stopping);

    let mut hibernated = SessionMachine::new();
    start_to_live(&mut hibernated, 0);
    let _ = hibernated.on_event(SessionEvent::HibernateRequested, 1);
    let _ = hibernated.on_event(SessionEvent::Hibernated, 2);
    assert_eq!(
        hibernated.on_event(SessionEvent::StopRequested, 3),
        vec![SessionEffect::StopEngine]
    );
    assert_eq!(*hibernated.phase(), SessionPhase::Stopping);

    let mut failed = SessionMachine::new();
    let _ = failed.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let _ = failed.on_event(
        SessionEvent::RfbFailed {
            reason: FailureReason::RfbAuth,
        },
        0,
    );
    assert_eq!(
        failed.on_event(SessionEvent::StopRequested, 1),
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::CloseRfb,
            SessionEffect::StopEngine,
        ]
    );
    assert_eq!(*failed.phase(), SessionPhase::Stopping);
    let fx = failed.on_event(SessionEvent::Stopped, 2);
    assert_eq!(fx.len(), 3);
}

#[test]
fn failed_can_retry_or_finish_on_stopped() {
    let mut sm = SessionMachine::new();
    let _ = sm.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let _ = sm.on_event(SessionEvent::RfbDisconnected, 0);
    assert!(matches!(sm.phase(), SessionPhase::Failed { .. }));
    let fx = sm.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        10,
    );
    assert_eq!(
        fx,
        vec![SessionEffect::LaunchEngine {
            profile: DisplayProfile::Stream
        }]
    );
    assert_eq!(*sm.phase(), SessionPhase::Starting);

    let mut stopped = SessionMachine::new();
    let _ = stopped.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        0,
    );
    let _ = stopped.on_event(SessionEvent::RfbDisconnected, 0);
    let fx = stopped.on_event(SessionEvent::Stopped, 5);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(false),
            SessionEffect::SetRequestsEnabled(false),
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*stopped.phase(), SessionPhase::Stopped);
}

#[test]
fn view_changed_updates_view_without_changing_phase_or_waking() {
    let mut stopped = SessionMachine::new();
    let fx = stopped.on_event(
        SessionEvent::ViewChanged {
            view: StreamView::MacMode,
        },
        0,
    );
    assert_eq!(
        fx,
        vec![
            SessionEffect::SetView(StreamView::MacMode),
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(stopped.view(), StreamView::MacMode);
    assert_eq!(*stopped.phase(), SessionPhase::Stopped);

    let mut syncing = SessionMachine::new();
    start_to_syncing(&mut syncing, 0);
    let mut live = SessionMachine::new();
    start_to_live(&mut live, 0);
    let mut paused = SessionMachine::new();
    start_to_paused(&mut paused, 0, PauseReason::Idle);
    let mut no_aqua = SessionMachine::new();
    start_to_syncing(&mut no_aqua, 0);
    let _ = no_aqua.on_event(SessionEvent::FullFrame { at_ms: 0 }, 0);
    let _ = no_aqua.on_event(SessionEvent::Tick { now_ms: 15_000 }, 15_000);
    for sm in [&mut syncing, &mut live, &mut paused, &mut no_aqua] {
        let before = *sm.phase();
        let fx = sm.on_event(
            SessionEvent::ViewChanged {
                view: StreamView::MacMode,
            },
            100,
        );
        assert_eq!(
            fx,
            vec![
                SessionEffect::SetView(StreamView::MacMode),
                SessionEffect::PublishSnapshot,
            ]
        );
        assert_eq!(sm.view(), StreamView::MacMode);
        assert_eq!(*sm.phase(), before);
    }
}

#[test]
fn invalid_events_are_ignored() {
    let mut stopped = SessionMachine::new();
    for event in [
        SessionEvent::EngineStarted,
        SessionEvent::QmpReady,
        SessionEvent::RfbConnected,
        SessionEvent::RfbReady {
            width: 1,
            height: 1,
        },
        SessionEvent::FullFrame { at_ms: 0 },
        SessionEvent::WindowsSnapshot { seq: 1, at_ms: 0 },
        SessionEvent::Paused,
        SessionEvent::Resumed,
        SessionEvent::StopRequested,
        SessionEvent::Stopped,
        SessionEvent::Tick { now_ms: 99 },
        SessionEvent::HibernateRequested,
        SessionEvent::WakeRequested {
            reason: WakeReason::Tray,
        },
    ] {
        assert!(stopped.on_event(event, 0).is_empty());
        assert_eq!(*stopped.phase(), SessionPhase::Stopped);
    }

    let mut live = SessionMachine::new();
    start_to_live(&mut live, 0);
    for event in [
        SessionEvent::EngineStarted,
        SessionEvent::QmpReady,
        SessionEvent::PasswordInstalled,
        SessionEvent::VncListenerReady,
        SessionEvent::RfbConnected,
        SessionEvent::Paused,
        SessionEvent::Resumed,
        SessionEvent::ResyncComplete,
        SessionEvent::PauseRequested {
            reason: PauseReason::User,
        },
    ] {
        let before = *live.phase();
        if matches!(
            event,
            SessionEvent::PauseRequested {
                reason: PauseReason::User
            }
        ) {
            let _ = live.on_event(event, 1);
            assert!(matches!(live.phase(), SessionPhase::Paused { .. }));
            continue;
        }
        let event_debug = format!("{event:?}");
        let fx = live.on_event(event, 1);
        assert!(fx.is_empty(), "unexpected effects for {event_debug}");
        assert_eq!(*live.phase(), before);
    }
}

#[test]
fn disconnect_during_no_aqua_restarts_sync_wait() {
    let mut sm = SessionMachine::new();
    start_to_syncing(&mut sm, 0);
    let _ = sm.on_event(SessionEvent::FullFrame { at_ms: 0 }, 0);
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 15_000 }, 15_000);
    assert_eq!(fx.len(), 2);
    let fx = sm.on_event(SessionEvent::RfbDisconnected, 16_000);
    assert_eq!(
        fx,
        vec![
            SessionEffect::CloseRfb,
            SessionEffect::RetryAfter { ms: 250 }
        ]
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 16_250 }, 16_250);
    assert_eq!(fx, vec![SessionEffect::ConnectRfb { full: true }]);
    let _ = sm.on_event(
        SessionEvent::RfbReady {
            width: 1920,
            height: 1080,
        },
        16_250,
    );
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: false,
            fresh_windows: false,
        }
    );
    let _ = sm.on_event(SessionEvent::FullFrame { at_ms: 16_400 }, 16_400);
    assert!(
        sm.on_event(SessionEvent::Tick { now_ms: 31_399 }, 31_399)
            .is_empty()
    );
    let fx = sm.on_event(SessionEvent::Tick { now_ms: 31_400 }, 31_400);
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
