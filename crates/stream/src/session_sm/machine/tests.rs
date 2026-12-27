use super::*;
use crate::types::DisplayProfile;

mod lifecycle;
mod prop_tests;
mod session;
mod stop_view;

const NOTICE_NO_AQUA: &str = "stream-notice-no-aqua-session";
const NOTICE_AQUA_READY: &str = "stream-notice-aqua-session-ready";
const NOTICE_STALE: &str = "stream-notice-windows-stale";
const NOTICE_FRESH: &str = "stream-notice-windows-fresh";

fn start_to_syncing(sm: &mut SessionMachine, now: u64) {
    let fx = sm.on_event(
        SessionEvent::StartStream {
            resume_from_hibernate: false,
        },
        now,
    );
    assert_eq!(
        fx,
        vec![SessionEffect::LaunchEngine {
            profile: DisplayProfile::Stream
        }]
    );
    assert_eq!(*sm.phase(), SessionPhase::Starting);
    assert!(sm.on_event(SessionEvent::EngineStarted, now).is_empty());
    let fx = sm.on_event(SessionEvent::QmpReady, now);
    assert_eq!(fx, vec![SessionEffect::InstallVncPassword]);
    assert!(sm.on_event(SessionEvent::PasswordInstalled, now).is_empty());
    let fx = sm.on_event(SessionEvent::VncListenerReady, now);
    assert_eq!(fx, vec![SessionEffect::ConnectRfb { full: true }]);
    assert_eq!(*sm.phase(), SessionPhase::Connecting { attempt: 0 });
    assert_eq!(sm.status(), SessionStatus::Connecting);
    assert!(sm.on_event(SessionEvent::RfbConnected, now).is_empty());
    let fx = sm.on_event(
        SessionEvent::RfbReady {
            width: 1920,
            height: 1080,
        },
        now,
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
            fresh_windows: false,
        }
    );
}

fn start_to_live(sm: &mut SessionMachine, now: u64) {
    start_to_syncing(sm, now);
    let fx = sm.on_event(SessionEvent::FullFrame { at_ms: now }, now);
    assert!(fx.is_empty());
    assert_eq!(
        *sm.phase(),
        SessionPhase::Syncing {
            full_frame: true,
            fresh_windows: false,
        }
    );
    let fx = sm.on_event(SessionEvent::AquaSessionSeen { at_ms: now }, now);
    assert!(fx.is_empty());
    let fx = sm.on_event(SessionEvent::WindowsSnapshot { seq: 5, at_ms: now }, now);
    assert_eq!(
        fx,
        vec![
            SessionEffect::ShowSurfaces(true),
            SessionEffect::ResyncComplete,
            SessionEffect::PublishSnapshot,
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Live);
    assert_eq!(sm.status(), SessionStatus::Connected);
}

fn start_to_paused(sm: &mut SessionMachine, now: u64, reason: PauseReason) {
    start_to_live(sm, now);
    let fx = sm.on_event(SessionEvent::PauseRequested { reason }, now);
    assert_eq!(
        fx,
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::SendQmpStop,
            SessionEffect::SetRequestsEnabled(false),
        ]
    );
    assert_eq!(*sm.phase(), SessionPhase::Paused { reason });
}
