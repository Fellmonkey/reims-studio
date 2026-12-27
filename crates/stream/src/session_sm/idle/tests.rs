use proptest::prelude::*;

use super::*;
use crate::types::StreamView;

fn quiet() -> IdleSignals {
    IdleSignals::default()
}

fn quick_config() -> PowerConfig {
    PowerConfig {
        idle_pause_delay_ms: 60_000,
        ..PowerConfig::default()
    }
}

#[test]
fn defaults_match_contract() {
    let config = PowerConfig::default();
    assert!(config.idle_pause);
    assert_eq!(config.idle_pause_delay_ms, 300_000);
    assert_eq!(config.idle_pause_delay_ms, DEFAULT_IDLE_PAUSE_DELAY_MS);
    assert_eq!(config.hibernate_after_ms, None);
    assert!(config.wake_on_input);
    assert_eq!(DEFAULT_IDLE_PAUSE_DELAY_MS, 300_000);
    assert_eq!(MIN_IDLE_PAUSE_DELAY_MS, 60_000);
    assert_eq!(MAX_IDLE_PAUSE_DELAY_MS, 86_400_000);
    assert_eq!(MIN_HIBERNATE_DELAY_MS, 60_000);
    let signals = IdleSignals::default();
    assert_eq!(signals.view, StreamView::AppWindows);
    assert_eq!(signals.open_app_windows, 0);
    let power = IdlePower::new();
    assert_eq!(power.quiet_for_ms(0), None);
}

#[test]
fn active_signals_prevent_pause_and_clear_markers() {
    let power = IdlePower::new();
    let config = quick_config();
    let mut candidates = Vec::new();
    let mut signals = quiet();
    signals.open_app_windows = 1;
    candidates.push(signals.clone());
    let mut signals = quiet();
    signals.guest_input_recent = true;
    candidates.push(signals.clone());
    let mut signals = quiet();
    signals.running_jobs = 1;
    candidates.push(signals.clone());
    let mut signals = quiet();
    signals.installer_active = true;
    candidates.push(signals.clone());
    let mut signals = quiet();
    signals.audio_active = true;
    candidates.push(signals.clone());
    let mut signals = quiet();
    signals.view = StreamView::MacMode;
    candidates.push(signals);
    for active in candidates {
        assert_eq!(power.evaluate(0, &config, &active), PowerDecision::None);
        assert_eq!(
            power.evaluate(10_000_000, &config, &active),
            PowerDecision::None
        );
        assert_eq!(power.quiet_for_ms(10_000_000), None);
    }

    assert_eq!(
        power.evaluate(1_000, &config, &quiet()),
        PowerDecision::None
    );
    assert_eq!(power.quiet_for_ms(2_000), Some(1_000));
    let mut audio = quiet();
    audio.audio_active = true;
    assert_eq!(power.evaluate(30_000, &config, &audio), PowerDecision::None);
    assert_eq!(power.quiet_for_ms(30_000), None);
    assert_eq!(
        power.evaluate(40_000, &config, &quiet()),
        PowerDecision::None
    );
    assert_eq!(power.quiet_for_ms(50_000), Some(10_000));
    assert_eq!(
        power.evaluate(99_999, &config, &quiet()),
        PowerDecision::None
    );
    assert_eq!(
        power.evaluate(100_000, &config, &quiet()),
        PowerDecision::RequestPause
    );
    assert_eq!(
        power.evaluate(150_000, &config, &quiet()),
        PowerDecision::RequestPause
    );
}

#[test]
fn idle_pause_can_be_disabled() {
    let power = IdlePower::new();
    let config = PowerConfig {
        idle_pause: false,
        idle_pause_delay_ms: 60_000,
        hibernate_after_ms: None,
        wake_on_input: true,
    };
    assert_eq!(power.evaluate(100, &config, &quiet()), PowerDecision::None);
    assert_eq!(power.quiet_for_ms(10_000), Some(9_900));
    assert_eq!(
        power.evaluate(10_000_000, &config, &quiet()),
        PowerDecision::None
    );
}

#[test]
fn mac_mode_clears_paused_tier_until_idle_again() {
    let config = PowerConfig {
        idle_pause_delay_ms: 60_000,
        hibernate_after_ms: Some(60_000),
        ..PowerConfig::default()
    };
    let mut power = IdlePower::new();
    power.on_paused(0);
    let mut signals = quiet();
    signals.view = StreamView::MacMode;
    signals.hibernate_supported = true;
    signals.hibernate_verified = true;
    assert_eq!(
        power.evaluate(1_000_000, &config, &signals),
        PowerDecision::None
    );
    assert_eq!(power.quiet_for_ms(1_000_000), None);

    signals.view = StreamView::AppWindows;
    assert_eq!(
        power.evaluate(2_000_000, &config, &signals),
        PowerDecision::None
    );
    assert_eq!(power.quiet_for_ms(2_000_000), Some(0));
    assert_eq!(
        power.evaluate(2_059_999, &config, &signals),
        PowerDecision::None
    );
    assert_eq!(
        power.evaluate(2_060_000, &config, &signals),
        PowerDecision::RequestPause
    );
}

#[test]
fn hibernate_tier_requires_paused_state_and_verified_support() {
    let mut power = IdlePower::new();
    let config = PowerConfig {
        idle_pause_delay_ms: 60_000,
        hibernate_after_ms: Some(60_000),
        wake_on_input: true,
        idle_pause: true,
    };
    let mut signals = quiet();
    signals.hibernate_supported = true;
    signals.hibernate_verified = true;
    assert_eq!(power.evaluate(0, &config, &signals), PowerDecision::None);
    assert_eq!(
        power.evaluate(60_000, &config, &signals),
        PowerDecision::RequestPause
    );
    power.on_paused(60_000);
    assert_eq!(power.quiet_for_ms(60_000), None);
    assert_eq!(
        power.evaluate(119_999, &config, &signals),
        PowerDecision::None
    );
    assert_eq!(
        power.evaluate(120_000, &config, &signals),
        PowerDecision::RequestHibernate
    );
    assert_eq!(
        power.evaluate(200_000, &config, &signals),
        PowerDecision::RequestHibernate
    );
    power.on_resumed(200_000);
    assert_eq!(power.quiet_for_ms(250_000), Some(50_000));
    assert_eq!(
        power.evaluate(259_999, &config, &signals),
        PowerDecision::None
    );
    assert_eq!(
        power.evaluate(260_000, &config, &signals),
        PowerDecision::RequestPause
    );

    let cases = [
        (true, false, Some(60_000), PowerDecision::None),
        (false, true, Some(60_000), PowerDecision::None),
        (true, true, None, PowerDecision::None),
        (true, true, Some(60_000), PowerDecision::RequestHibernate),
    ];
    for (supported, verified, after, expected) in cases {
        let mut power = IdlePower::new();
        power.on_paused(1_000);
        let mut signals = quiet();
        signals.hibernate_supported = supported;
        signals.hibernate_verified = verified;
        let config = PowerConfig {
            hibernate_after_ms: after,
            ..config
        };
        assert_eq!(power.evaluate(61_000, &config, &signals), expected);
    }

    let idle_off = PowerConfig {
        idle_pause: false,
        hibernate_after_ms: Some(60_000),
        ..config
    };
    let mut power = IdlePower::new();
    power.on_paused(0);
    signals.hibernate_supported = true;
    signals.hibernate_verified = true;
    assert_eq!(
        power.evaluate(60_000, &idle_off, &signals),
        PowerDecision::RequestHibernate
    );
}

#[test]
fn configured_delay_is_used_as_is() {
    let power = IdlePower::new();
    let config = PowerConfig {
        idle_pause_delay_ms: 500,
        ..PowerConfig::default()
    };
    assert_eq!(
        power.evaluate(1_000, &config, &quiet()),
        PowerDecision::None
    );
    assert_eq!(
        power.evaluate(1_499, &config, &quiet()),
        PowerDecision::None
    );
    assert_eq!(
        power.evaluate(1_500, &config, &quiet()),
        PowerDecision::RequestPause
    );
}

#[derive(Debug, Clone)]
enum IdleOp {
    Evaluate {
        delta: u64,
        activity: u8,
        flags: u8,
        config: u8,
    },
    Paused {
        delta: u64,
    },
    Resumed {
        delta: u64,
    },
}

fn idle_op_strategy() -> impl Strategy<Value = IdleOp> {
    prop_oneof![
        (0u64..=200_000, 0u8..7, 0u8..4, 0u8..16).prop_map(|(delta, activity, flags, config)| {
            IdleOp::Evaluate {
                delta,
                activity,
                flags,
                config,
            }
        }),
        (0u64..=200_000).prop_map(|delta| IdleOp::Paused { delta }),
        (0u64..=200_000).prop_map(|delta| IdleOp::Resumed { delta }),
    ]
}

fn signals_for(activity: u8, flags: u8) -> IdleSignals {
    let mut signals = IdleSignals::default();
    match activity {
        1 => signals.open_app_windows = 1,
        2 => signals.guest_input_recent = true,
        3 => signals.running_jobs = 2,
        4 => signals.installer_active = true,
        5 => signals.audio_active = true,
        6 => signals.view = StreamView::MacMode,
        _ => {}
    }
    signals.hibernate_supported = flags & 1 != 0;
    signals.hibernate_verified = flags & 2 != 0;
    signals
}

fn config_for(bits: u8) -> PowerConfig {
    PowerConfig {
        idle_pause: bits & 1 != 0,
        idle_pause_delay_ms: 60_000,
        hibernate_after_ms: (bits & 2 != 0).then_some(60_000),
        wake_on_input: true,
    }
}

proptest! {
    #[test]
    fn idle_power_is_deterministic_and_decisions_are_justified(
        ops in prop::collection::vec(idle_op_strategy(), 0..120)
    ) {
        let mut first = IdlePower::new();
        let mut second = IdlePower::new();
        let mut now = 0_u64;
        for op in ops {
            match op {
                IdleOp::Evaluate { delta, activity, flags, config } => {
                    now = now.saturating_add(delta);
                    let cfg = config_for(config);
                    let signals = signals_for(activity, flags);
                    let decision = first.evaluate(now, &cfg, &signals);
                    let replay = second.evaluate(now, &cfg, &signals);
                    prop_assert_eq!(decision, replay);
                    prop_assert_eq!(first.quiet_for_ms(now), second.quiet_for_ms(now));
                    let active = activity != 0;
                    if active {
                        prop_assert_eq!(decision, PowerDecision::None);
                        prop_assert_eq!(first.quiet_for_ms(now), None);
                    }
                    match decision {
                        PowerDecision::None => {
                            if !active
                                && let Some(quiet) = first.quiet_for_ms(now)
                                && cfg.idle_pause
                                && quiet >= cfg.idle_pause_delay_ms
                            {
                                prop_assert!(false, "quiet long enough but no pause requested");
                            }
                        }
                        PowerDecision::RequestPause => {
                            prop_assert!(!active);
                            prop_assert!(cfg.idle_pause);
                            let quiet = first.quiet_for_ms(now).unwrap_or(0);
                            prop_assert!(quiet >= cfg.idle_pause_delay_ms);
                        }
                        PowerDecision::RequestHibernate => {
                            prop_assert!(!active);
                            prop_assert!(signals.hibernate_supported);
                            prop_assert!(signals.hibernate_verified);
                            prop_assert!(cfg.hibernate_after_ms.is_some());
                            prop_assert_eq!(first.quiet_for_ms(now), None);
                        }
                    }
                }
                IdleOp::Paused { delta } => {
                    now = now.saturating_add(delta);
                    first.on_paused(now);
                    second.on_paused(now);
                    prop_assert_eq!(first.quiet_for_ms(now), None);
                }
                IdleOp::Resumed { delta } => {
                    now = now.saturating_add(delta);
                    first.on_resumed(now);
                    second.on_resumed(now);
                    prop_assert_eq!(first.quiet_for_ms(now), Some(0));
                    prop_assert_eq!(first.quiet_for_ms(now), second.quiet_for_ms(now));
                }
            }
        }
    }
}
