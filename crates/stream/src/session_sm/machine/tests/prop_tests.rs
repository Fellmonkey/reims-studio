use proptest::prelude::*;

use super::*;
use crate::session_sm::{
    DegradeReason, FailureReason, PauseReason, SessionEffect, SessionEvent, SessionPhase,
    SessionStatus, WakeReason,
};
use crate::types::{DisplayProfile, StreamView};

#[derive(Debug, Clone)]
enum TestOp {
    Start(bool),
    EngineStarted,
    QmpReady,
    PasswordInstalled,
    VncListenerReady,
    RfbConnected,
    RfbReady,
    RfbAuthFailed,
    RfbProtocolFailed,
    RfbTransientFailed,
    RfbDisconnected,
    FullFrame,
    DamageFrame,
    WindowsSnapshot(u64),
    AquaSession,
    WindowsStale,
    WindowsFresh,
    UserInput,
    JobStarted(u64),
    JobFinished(u64),
    AudioActive(bool),
    Pause(PauseReason),
    Paused,
    Wake(WakeReason),
    Resumed,
    ResyncComplete,
    HibernateRequested,
    HibernateProgress(Option<u8>),
    Hibernated,
    HibernateFailed,
    StopRequested,
    Stopped,
    View(StreamView),
    Tick,
}

fn op_strategy() -> impl Strategy<Value = TestOp> {
    prop_oneof![
        any::<bool>().prop_map(TestOp::Start),
        Just(TestOp::EngineStarted),
        Just(TestOp::QmpReady),
        Just(TestOp::PasswordInstalled),
        Just(TestOp::VncListenerReady),
        Just(TestOp::RfbConnected),
        Just(TestOp::RfbReady),
        Just(TestOp::RfbAuthFailed),
        Just(TestOp::RfbProtocolFailed),
        Just(TestOp::RfbTransientFailed),
        Just(TestOp::RfbDisconnected),
        Just(TestOp::FullFrame),
        Just(TestOp::DamageFrame),
        (0_u64..16).prop_map(TestOp::WindowsSnapshot),
        Just(TestOp::AquaSession),
        Just(TestOp::WindowsStale),
        Just(TestOp::WindowsFresh),
        Just(TestOp::UserInput),
        (0_u64..8).prop_map(TestOp::JobStarted),
        (0_u64..8).prop_map(TestOp::JobFinished),
        any::<bool>().prop_map(TestOp::AudioActive),
        prop_oneof![Just(PauseReason::User), Just(PauseReason::Idle)].prop_map(TestOp::Pause),
        Just(TestOp::Paused),
        prop_oneof![
            Just(WakeReason::Input),
            Just(WakeReason::Tray),
            Just(WakeReason::Job),
            Just(WakeReason::ViewSwitch),
        ]
        .prop_map(TestOp::Wake),
        Just(TestOp::Resumed),
        Just(TestOp::ResyncComplete),
        Just(TestOp::HibernateRequested),
        prop::option::of(0_u8..=100).prop_map(TestOp::HibernateProgress),
        Just(TestOp::Hibernated),
        Just(TestOp::HibernateFailed),
        Just(TestOp::StopRequested),
        Just(TestOp::Stopped),
        prop_oneof![Just(StreamView::AppWindows), Just(StreamView::MacMode)].prop_map(TestOp::View),
        Just(TestOp::Tick),
    ]
}

fn to_event(op: TestOp, now: u64) -> SessionEvent {
    match op {
        TestOp::Start(resume) => SessionEvent::StartStream {
            resume_from_hibernate: resume,
        },
        TestOp::EngineStarted => SessionEvent::EngineStarted,
        TestOp::QmpReady => SessionEvent::QmpReady,
        TestOp::PasswordInstalled => SessionEvent::PasswordInstalled,
        TestOp::VncListenerReady => SessionEvent::VncListenerReady,
        TestOp::RfbConnected => SessionEvent::RfbConnected,
        TestOp::RfbReady => SessionEvent::RfbReady {
            width: 1920,
            height: 1080,
        },
        TestOp::RfbAuthFailed => SessionEvent::RfbFailed {
            reason: FailureReason::RfbAuth,
        },
        TestOp::RfbProtocolFailed => SessionEvent::RfbFailed {
            reason: FailureReason::RfbProtocol,
        },
        TestOp::RfbTransientFailed => SessionEvent::RfbFailed {
            reason: FailureReason::Timeout,
        },
        TestOp::RfbDisconnected => SessionEvent::RfbDisconnected,
        TestOp::FullFrame => SessionEvent::FullFrame { at_ms: now },
        TestOp::DamageFrame => SessionEvent::DamageFrame,
        TestOp::WindowsSnapshot(seq) => SessionEvent::WindowsSnapshot { seq, at_ms: now },
        TestOp::AquaSession => SessionEvent::AquaSessionSeen { at_ms: now },
        TestOp::WindowsStale => SessionEvent::WindowsStale,
        TestOp::WindowsFresh => SessionEvent::WindowsFresh,
        TestOp::UserInput => SessionEvent::UserInput { at_ms: now },
        TestOp::JobStarted(id) => SessionEvent::JobStarted { id },
        TestOp::JobFinished(id) => SessionEvent::JobFinished { id },
        TestOp::AudioActive(active) => SessionEvent::AudioActive(active),
        TestOp::Pause(reason) => SessionEvent::PauseRequested { reason },
        TestOp::Paused => SessionEvent::Paused,
        TestOp::Wake(reason) => SessionEvent::WakeRequested { reason },
        TestOp::Resumed => SessionEvent::Resumed,
        TestOp::ResyncComplete => SessionEvent::ResyncComplete,
        TestOp::HibernateRequested => SessionEvent::HibernateRequested,
        TestOp::HibernateProgress(percent) => SessionEvent::HibernateProgress { percent },
        TestOp::Hibernated => SessionEvent::Hibernated,
        TestOp::HibernateFailed => SessionEvent::HibernateFailed {
            reason: "failed".to_owned(),
        },
        TestOp::StopRequested => SessionEvent::StopRequested,
        TestOp::Stopped => SessionEvent::Stopped,
        TestOp::View(view) => SessionEvent::ViewChanged { view },
        TestOp::Tick => SessionEvent::Tick { now_ms: now },
    }
}

fn expected_status(phase: &SessionPhase) -> SessionStatus {
    match phase {
        SessionPhase::Stopped => SessionStatus::Stopped,
        SessionPhase::Starting | SessionPhase::Connecting { .. } | SessionPhase::Syncing { .. } => {
            SessionStatus::Connecting
        }
        SessionPhase::Live => SessionStatus::Connected,
        SessionPhase::Degraded { reason } => match reason {
            DegradeReason::RfbDisconnected => SessionStatus::Reconnecting,
            DegradeReason::WindowsStale => SessionStatus::StaleWindows,
            DegradeReason::NoAquaSession => SessionStatus::WaitingForLogin,
        },
        SessionPhase::Paused { .. } => SessionStatus::Paused,
        SessionPhase::Waking => SessionStatus::Waking,
        SessionPhase::Hibernating { .. } => SessionStatus::Hibernating,
        SessionPhase::Hibernated => SessionStatus::Hibernated,
        SessionPhase::Stopping => SessionStatus::Stopping,
        SessionPhase::Failed { .. } => SessionStatus::Failed,
    }
}

fn allowed_transition(prev: SessionPhase, next: SessionPhase) -> bool {
    use SessionPhase::{
        Connecting, Degraded, Failed, Hibernated, Hibernating, Live, Paused, Starting, Stopped,
        Stopping, Syncing, Waking,
    };
    matches!(
        (prev, next),
        (Syncing { .. }, Syncing { .. })
            | (Connecting { .. }, Connecting { .. })
            | (Paused { .. }, Paused { .. })
            | (Hibernating { .. }, Hibernating { .. })
            | (Failed { .. }, Failed { .. })
            | (Stopped, Starting)
            | (Starting, Connecting { .. })
            | (Starting, Failed { .. })
            | (Starting, Stopping)
            | (Connecting { .. }, Syncing { .. })
            | (
                Connecting { .. },
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
            )
            | (Connecting { .. }, Failed { .. })
            | (Connecting { .. }, Stopping)
            | (Syncing { .. }, Live)
            | (
                Syncing { .. },
                Degraded {
                    reason: DegradeReason::NoAquaSession,
                },
            )
            | (
                Syncing { .. },
                Degraded {
                    reason: DegradeReason::WindowsStale,
                },
            )
            | (
                Syncing { .. },
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
            )
            | (Syncing { .. }, Stopping)
            | (Live, Syncing { .. })
            | (
                Live,
                Degraded {
                    reason: DegradeReason::WindowsStale,
                },
            )
            | (
                Live,
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
            )
            | (Live, Paused { .. })
            | (Live, Hibernating { .. })
            | (Live, Stopping)
            | (
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
                Connecting { .. },
            )
            | (
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
                Stopping,
            )
            | (
                Degraded {
                    reason: DegradeReason::WindowsStale,
                },
                Live,
            )
            | (
                Degraded {
                    reason: DegradeReason::WindowsStale,
                },
                Syncing { .. },
            )
            | (
                Degraded {
                    reason: DegradeReason::WindowsStale,
                },
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
            )
            | (
                Degraded {
                    reason: DegradeReason::WindowsStale,
                },
                Stopping,
            )
            | (
                Degraded {
                    reason: DegradeReason::NoAquaSession,
                },
                Live,
            )
            | (
                Degraded {
                    reason: DegradeReason::NoAquaSession,
                },
                Syncing { .. },
            )
            | (
                Degraded {
                    reason: DegradeReason::NoAquaSession,
                },
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
            )
            | (
                Degraded {
                    reason: DegradeReason::NoAquaSession,
                },
                Stopping,
            )
            | (Paused { .. }, Waking)
            | (Paused { .. }, Hibernating { .. })
            | (Paused { .. }, Stopping)
            | (Waking, Live)
            | (Waking, Failed { .. })
            | (
                Waking,
                Degraded {
                    reason: DegradeReason::RfbDisconnected,
                },
            )
            | (Waking, Stopping)
            | (Hibernating { .. }, Hibernated)
            | (Hibernating { .. }, Paused { .. })
            | (Hibernating { .. }, Stopping)
            | (Hibernated, Starting)
            | (Hibernated, Stopping)
            | (Stopping, Stopped)
            | (Failed { .. }, Starting)
            | (Failed { .. }, Stopping)
            | (Failed { .. }, Stopped)
    ) || prev == next
}

fn check_transition_effects(
    prev: SessionPhase,
    next: SessionPhase,
    effects: &[SessionEffect],
) -> Result<(), TestCaseError> {
    let has = |wanted: &SessionEffect| effects.contains(wanted);
    match next {
        SessionPhase::Starting => {
            prop_assert_eq!(
                effects.first(),
                Some(&SessionEffect::LaunchEngine {
                    profile: DisplayProfile::Stream
                })
            );
        }
        SessionPhase::Connecting { .. } => {
            let connect_full = has(&SessionEffect::ConnectRfb { full: true });
            prop_assert!(connect_full);
        }
        SessionPhase::Syncing { .. } => {
            if matches!(prev, SessionPhase::Connecting { .. } | SessionPhase::Live) {
                prop_assert!(has(&SessionEffect::SetRequestsEnabled(true)));
                prop_assert!(has(&SessionEffect::RequestFullRefresh));
            }
        }
        SessionPhase::Live => {
            prop_assert!(has(&SessionEffect::PublishSnapshot));
            if matches!(prev, SessionPhase::Syncing { .. } | SessionPhase::Waking)
                || matches!(
                    prev,
                    SessionPhase::Degraded {
                        reason: DegradeReason::NoAquaSession
                    }
                )
            {
                prop_assert!(has(&SessionEffect::ResyncComplete));
            }
        }
        SessionPhase::Paused { .. } => {
            if matches!(prev, SessionPhase::Live) {
                prop_assert_eq!(
                    effects,
                    &[
                        SessionEffect::FlushInputs,
                        SessionEffect::SendQmpStop,
                        SessionEffect::SetRequestsEnabled(false),
                    ]
                );
            } else {
                let from_hibernating = matches!(prev, SessionPhase::Hibernating { .. });
                prop_assert!(from_hibernating);
                prop_assert!(has(&SessionEffect::PublishSnapshot));
            }
        }
        SessionPhase::Waking => {
            let from_paused = matches!(prev, SessionPhase::Paused { .. });
            prop_assert!(from_paused);
            prop_assert_eq!(
                effects,
                &[SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock,]
            );
        }
        SessionPhase::Hibernating { .. } => {
            if !matches!(prev, SessionPhase::Hibernating { .. }) {
                prop_assert!(has(&SessionEffect::FlushInputs));
                prop_assert!(has(&SessionEffect::RequestHibernate));
            }
        }
        SessionPhase::Hibernated => {
            let from_hibernating = matches!(prev, SessionPhase::Hibernating { .. });
            prop_assert!(from_hibernating);
            prop_assert_eq!(
                effects,
                &[
                    SessionEffect::CloseRfb,
                    SessionEffect::ShowSurfaces(false),
                    SessionEffect::PublishSnapshot,
                ]
            );
        }
        SessionPhase::Stopping => {
            prop_assert!(has(&SessionEffect::StopEngine) || has(&SessionEffect::CancelHibernate));
        }
        SessionPhase::Stopped => {
            let from_stopping_or_failed =
                matches!(prev, SessionPhase::Stopping | SessionPhase::Failed { .. });
            prop_assert!(from_stopping_or_failed);
            prop_assert!(has(&SessionEffect::PublishSnapshot));
        }
        SessionPhase::Failed { reason } => match prev {
            SessionPhase::Starting => prop_assert!(matches!(
                reason,
                FailureReason::VncConnect | FailureReason::ResumeProfileMismatch
            )),
            SessionPhase::Connecting { .. } => prop_assert!(matches!(
                reason,
                FailureReason::RfbAuth
                    | FailureReason::RfbProtocol
                    | FailureReason::ResumeProfileMismatch
            )),
            SessionPhase::Waking => prop_assert_eq!(reason, FailureReason::Timeout),
            _ => prop_assert!(false, "unexpected failure from {prev:?}"),
        },
        SessionPhase::Degraded { reason } => match reason {
            DegradeReason::RfbDisconnected => {
                prop_assert!(has(&SessionEffect::CloseRfb));
                let has_retry = effects.iter().any(|effect| {
                    matches!(effect, SessionEffect::RetryAfter { ms } if *ms >= 250 && *ms <= 2_000)
                });
                prop_assert!(has_retry);
            }
            DegradeReason::WindowsStale => {
                prop_assert_eq!(effects, &[SessionEffect::Notice { key: NOTICE_STALE }]);
            }
            DegradeReason::NoAquaSession => {
                prop_assert_eq!(
                    effects,
                    &[
                        SessionEffect::Notice {
                            key: NOTICE_NO_AQUA
                        },
                        SessionEffect::PublishSnapshot,
                    ]
                );
            }
        },
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn transitions_stay_within_contract_and_replay_deterministically(
        steps in prop::collection::vec((0_u64..=6_000, op_strategy()), 0..160)
    ) {
        let mut first = SessionMachine::new();
        let mut second = SessionMachine::new();
        let mut now = 0_u64;
        for (delta, op) in steps {
            now = now.saturating_add(delta);
            let expected_view = match &op {
                TestOp::View(view) => Some(*view),
                _ => None,
            };
            let event = to_event(op, now);
            let event_debug = format!("{event:?}");
            let view_before = first.view();
            let prev_phase = *first.phase();
            let effects = first.on_event(event.clone(), now);
            let replay = second.on_event(event, now);
            prop_assert_eq!(&effects, &replay);
            prop_assert_eq!(first.phase(), second.phase());
            prop_assert_eq!(first.view(), second.view());
            let next_phase = *first.phase();
            prop_assert_eq!(first.status(), expected_status(&next_phase));
            prop_assert!(
                allowed_transition(prev_phase, next_phase),
                "{prev_phase:?} -> {next_phase:?} via {event_debug}"
            );
            if let Some(view) = expected_view {
                prop_assert_eq!(first.view(), view);
                prop_assert_eq!(
                    &effects,
                    &vec![SessionEffect::SetView(view), SessionEffect::PublishSnapshot]
                );
                prop_assert_eq!(prev_phase, next_phase, "ViewChanged must not change phase");
            } else {
                prop_assert_eq!(first.view(), view_before);
                if next_phase != prev_phase {
                    check_transition_effects(prev_phase, next_phase, &effects)?;
                }
            }
        }
    }
}
