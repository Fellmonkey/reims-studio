use proptest::prelude::*;

use super::*;
use crate::types::{DisplayProfile, StreamView};

#[test]
fn latest_wins_publish_take_and_revision() {
    let slot: LatestWins<u32> = LatestWins::new();
    assert!(!slot.is_filled());
    assert_eq!(slot.revision(), 0);
    assert_eq!(slot.take(), None);
    assert_eq!(slot.latest(), None);
    assert_eq!(slot.publish(1), None);
    assert!(slot.is_filled());
    assert_eq!(slot.revision(), 1);
    assert_eq!(slot.latest(), Some(1));
    assert_eq!(slot.publish(2), Some(1));
    assert_eq!(slot.publish(3), Some(2));
    assert_eq!(slot.revision(), 3);
    assert_eq!(slot.latest(), Some(3));
    assert!(slot.is_filled());
    assert_eq!(slot.take(), Some(3));
    assert!(!slot.is_filled());
    assert_eq!(slot.take(), None);
    assert_eq!(slot.revision(), 3);
    assert_eq!(slot.publish(4), None);
    let clone = slot.clone();
    assert_eq!(clone.publish(5), Some(4));
    assert_eq!(slot.take(), Some(5));
    assert_eq!(slot.revision(), 5);
    let default: LatestWins<String> = LatestWins::default();
    assert!(!default.is_filled());
    assert!(format!("{default:?}").contains("LatestWins"));
}

#[derive(Debug, Clone)]
enum SlotOp {
    Publish(u32),
    Take,
}

proptest! {
    #[test]
    fn latest_wins_matches_single_slot_model(
        ops in prop::collection::vec(
            prop_oneof![any::<u32>().prop_map(SlotOp::Publish), Just(SlotOp::Take)],
            0..200,
        )
    ) {
        let slot: LatestWins<u32> = LatestWins::new();
        let mut model: Option<u32> = None;
        let mut revision = 0_u64;
        for op in ops {
            match op {
                SlotOp::Publish(value) => {
                    prop_assert_eq!(slot.publish(value), model);
                    model = Some(value);
                    revision += 1;
                }
                SlotOp::Take => {
                    prop_assert_eq!(slot.take(), model);
                    model = None;
                }
            }
            prop_assert_eq!(slot.is_filled(), model.is_some());
            prop_assert_eq!(slot.latest(), model);
            prop_assert_eq!(slot.revision(), revision);
        }
    }
}

fn sample_snapshot(now_ms: u64) -> StreamUiSnapshot {
    StreamUiSnapshot {
        revision: 7,
        updated_at_ms: now_ms,
        vm: "default".to_owned(),
        profile: DisplayProfile::Stream,
        status: SessionStatus::Connected,
        view: Some(StreamView::AppWindows),
        width: 1920,
        height: 1080,
        fps: 60,
        windows: vec![UiWindow {
            id: 42,
            app: "Notes".to_owned(),
            bundle: "com.apple.Notes".to_owned(),
            title: "Notes".to_owned(),
            visible: true,
            minimized: false,
        }],
        front_pid: Some(501),
        windows_stale: false,
        quiet_ms: Some(1200),
        auto_pause_in_ms: Some(298_800),
        jobs: vec![UiAppJob {
            id: 9,
            op: "install".to_owned(),
            label: "Example.app".to_owned(),
            state: UiAppJobState::Running,
        }],
        failure: None,
        notice: None,
        surfaces_visible: true,
    }
}

#[test]
fn snapshot_is_deterministic_pure_data() {
    assert_eq!(SNAPSHOT_MIN_INTERVAL_MS, 250);
    assert_eq!(SNAPSHOT_HEARTBEAT_MS, 500);
    let snapshot = sample_snapshot(1_000);
    assert_eq!(snapshot.clone(), snapshot);
    assert_eq!(sample_snapshot(1_000), snapshot);
    assert_ne!(sample_snapshot(1_001), snapshot);
    assert!(format!("{snapshot:?}").contains("StreamUiSnapshot"));

    let states = [
        UiAppJobState::Running,
        UiAppJobState::Done,
        UiAppJobState::Failed {
            code: "apps-error-install-failed".to_owned(),
        },
    ];
    assert_ne!(states[0], states[1]);
    assert_ne!(states[1], states[2]);
    assert_eq!(
        states[2].clone(),
        UiAppJobState::Failed {
            code: "apps-error-install-failed".to_owned()
        }
    );
    let ui_window = snapshot.windows[0].clone();
    assert_eq!(ui_window.app, "Notes");
}
