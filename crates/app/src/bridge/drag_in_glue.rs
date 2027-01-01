//! Bridge glue for streamed surface drop targets.
//!
//! Converts the platform present layer's host drag event into the guest
//! bridge's drag-in relay input and builds the synchronous [`DragSink`] a
//! present backend starts with, so streamed surfaces reuse the existing
//! drag-in coordinator without an HTTP hop or a second DnD pipeline.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "streamed surface drag adapter consumed by the stream engine integration"
    )
)]

use std::sync::Arc;

use reims_guest_bridge::{DragInRelay, HostDragEvent, HostDragPhase};
use reims_platform::present::{
    DragSink, HostDragEvent as PresentDragEvent, HostDragPhase as PresentDragPhase,
};

/// Converts one present-layer host drag event and submits it to `relay`
/// in-process, validating it first and never waiting for a guest effect.
///
/// Returns `false` when the event is invalid or the relay has no coordinator
/// installed; the caller's drop target then declines the OS drag at once.
pub(crate) fn submit_present_drag(relay: &DragInRelay, event: PresentDragEvent) -> bool {
    let event = HostDragEvent {
        session: event.session,
        phase: match event.phase {
            PresentDragPhase::Enter => HostDragPhase::Enter,
            PresentDragPhase::Over => HostDragPhase::Over,
            PresentDragPhase::Leave => HostDragPhase::Leave,
            PresentDragPhase::Drop => HostDragPhase::Drop,
        },
        display_index: event.display_index,
        norm_x: event.norm_x,
        norm_y: event.norm_y,
        in_image: event.in_image,
        paths: event.paths,
    };
    relay.submit_host_event(event, None)
}

/// Builds the synchronous [`DragSink`] a present backend starts with: every
/// drop-target event is forwarded to `relay` through [`submit_present_drag`].
/// The closure never blocks and answers `false` for an invalid event or a
/// relay with no installed coordinator.
pub(crate) fn drag_sink(relay: DragInRelay) -> DragSink {
    Arc::new(move |event| submit_present_drag(&relay, event))
}

#[cfg(test)]
mod tests {
    use super::{drag_sink, submit_present_drag};
    use reims_guest_bridge::{DragInRelay, HostDragEvent, HostDragPhase};
    use reims_platform::present::{
        HostDragEvent as PresentDragEvent, HostDragPhase as PresentDragPhase,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn present_event(phase: PresentDragPhase) -> PresentDragEvent {
        PresentDragEvent {
            session: 42,
            phase,
            display_index: 1,
            norm_x: 0.125,
            norm_y: 0.875,
            in_image: phase != PresentDragPhase::Leave,
            paths: if phase == PresentDragPhase::Enter {
                vec![String::from("C:\\Users\\demo\\drop.txt")]
            } else {
                Vec::new()
            },
        }
    }

    fn expected(phase: HostDragPhase, in_image: bool, paths: Vec<&str>) -> HostDragEvent {
        HostDragEvent {
            session: 42,
            phase,
            display_index: 1,
            norm_x: 0.125,
            norm_y: 0.875,
            in_image,
            paths: paths.into_iter().map(String::from).collect(),
        }
    }

    #[test]
    fn submit_present_drag_passes_every_phase_and_field_through() {
        let relay = DragInRelay::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler_seen = Arc::clone(&seen);
        relay.set_host_handler(Arc::new(move |event, reply| {
            assert!(reply.is_none(), "the adapter never requests a drop reply");
            handler_seen.lock().expect("seen events").push(event);
        }));
        let cases = [
            (
                PresentDragPhase::Enter,
                HostDragPhase::Enter,
                true,
                vec!["C:\\Users\\demo\\drop.txt"],
            ),
            (PresentDragPhase::Over, HostDragPhase::Over, true, vec![]),
            (PresentDragPhase::Leave, HostDragPhase::Leave, false, vec![]),
            (PresentDragPhase::Drop, HostDragPhase::Drop, true, vec![]),
        ];
        let mut expected_events = Vec::new();
        for (present, bridge, in_image, paths) in &cases {
            assert!(submit_present_drag(&relay, present_event(*present)));
            expected_events.push(expected(*bridge, *in_image, paths.clone()));
        }
        let over_off = PresentDragEvent {
            in_image: false,
            ..present_event(PresentDragPhase::Over)
        };
        assert!(submit_present_drag(&relay, over_off));
        expected_events.push(expected(HostDragPhase::Over, false, vec![]));
        assert_eq!(*seen.lock().expect("seen events"), expected_events);
    }

    #[test]
    fn drag_sink_forwards_present_events_through_the_relay() {
        let relay = DragInRelay::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        relay.set_host_handler(Arc::new(move |event, _| {
            assert_eq!(event.session, 42);
            handler_calls.fetch_add(1, Ordering::Relaxed);
        }));
        let sink = drag_sink(relay);
        let event = present_event(PresentDragPhase::Enter);
        assert!((*sink)(event.clone()));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let mut invalid = event;
        invalid.session = 0;
        assert!(!(*sink)(invalid));
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "an invalid event is refused before the handler"
        );
    }

    #[test]
    fn submit_present_drag_rejects_invalid_events_without_calling_the_handler() {
        let relay = DragInRelay::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        relay.set_host_handler(Arc::new(move |_, _| {
            handler_calls.fetch_add(1, Ordering::Relaxed);
        }));
        let mut cases = vec![
            PresentDragEvent {
                session: 0,
                ..present_event(PresentDragPhase::Enter)
            },
            PresentDragEvent {
                norm_x: 1.5,
                ..present_event(PresentDragPhase::Over)
            },
            PresentDragEvent {
                norm_x: -0.1,
                ..present_event(PresentDragPhase::Over)
            },
            PresentDragEvent {
                norm_y: f64::NAN,
                ..present_event(PresentDragPhase::Over)
            },
            PresentDragEvent {
                norm_x: f64::INFINITY,
                ..present_event(PresentDragPhase::Drop)
            },
        ];
        let mut enter_without_paths = present_event(PresentDragPhase::Enter);
        enter_without_paths.paths.clear();
        cases.push(enter_without_paths);
        cases.push(PresentDragEvent {
            paths: vec![String::new()],
            ..present_event(PresentDragPhase::Enter)
        });
        for phase in [
            PresentDragPhase::Over,
            PresentDragPhase::Leave,
            PresentDragPhase::Drop,
        ] {
            cases.push(PresentDragEvent {
                paths: vec![String::from("C:\\late.txt")],
                ..present_event(phase)
            });
        }
        for event in cases {
            assert!(!event.is_valid(), "case must be invalid: {event:?}");
            assert!(!submit_present_drag(&relay, event));
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "invalid events never reach the handler"
        );
    }

    #[test]
    fn submit_present_drag_without_a_coordinator_declines_every_phase() {
        let relay = DragInRelay::new();
        let phases = [
            PresentDragPhase::Enter,
            PresentDragPhase::Over,
            PresentDragPhase::Leave,
            PresentDragPhase::Drop,
        ];
        for phase in phases {
            assert!(!submit_present_drag(&relay, present_event(phase)));
        }
        let sink = drag_sink(relay);
        for phase in phases {
            assert!(!(*sink)(present_event(phase)));
        }
    }

    #[test]
    fn session_accessors_expose_only_the_wired_active_relay() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        assert!(crate::bridge::sessions::active_drag_in_relay(&studio).is_none());
        assert!(crate::bridge::sessions::drag_in_relay(&studio, &studio.vm.name).is_none());

        let active_name = studio.vm.name.clone();
        let relay = DragInRelay::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        relay.set_host_handler(Arc::new(move |_, _| {
            handler_calls.fetch_add(1, Ordering::Relaxed);
        }));
        let active_session = studio.bridge.fresh_session(&active_name);
        let (active_stop, _active_stopped) = tokio::sync::oneshot::channel();
        studio.bridge.vms.insert(
            active_name.clone(),
            crate::state::VmBridgeSession {
                session: active_session,
                stop: Arc::new(Mutex::new(Some(active_stop))),
                healthy: true,
                health_failures: 0,
                health_pending: false,
                served_port: None,
                served_token: None,
                install_secret: None,
                guest_tools_handle: None,
                clipboard_policy_handle: None,
                dns_policy_handle: None,
                windows_feed: None,
                menubar_feed: None,
                apps_jobs: None,
                drag_in: Some(relay),
            },
        );
        let other_session = studio.bridge.fresh_session("other-vm");
        let (other_stop, _other_stopped) = tokio::sync::oneshot::channel();
        studio.bridge.vms.insert(
            String::from("other-vm"),
            crate::state::VmBridgeSession {
                session: other_session,
                stop: Arc::new(Mutex::new(Some(other_stop))),
                healthy: true,
                health_failures: 0,
                health_pending: false,
                served_port: None,
                served_token: None,
                install_secret: None,
                guest_tools_handle: None,
                clipboard_policy_handle: None,
                dns_policy_handle: None,
                windows_feed: None,
                menubar_feed: None,
                apps_jobs: None,
                drag_in: None,
            },
        );

        let exposed =
            crate::bridge::sessions::active_drag_in_relay(&studio).expect("wired active relay");
        assert!(crate::bridge::sessions::drag_in_relay(&studio, &active_name).is_some());
        assert!(crate::bridge::sessions::drag_in_relay(&studio, "other-vm").is_none());
        assert!(crate::bridge::sessions::drag_in_relay(&studio, "missing-vm").is_none());
        assert!(submit_present_drag(
            &exposed,
            present_event(PresentDragPhase::Enter)
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn start_drag_in_for_installs_a_relay_for_a_stream_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let relay = crate::bridge::drag_in::start_drag_in_for(directory.path(), "demo")
            .expect("coordinator starts");
        assert!(relay.submit_host_event(expected(HostDragPhase::Over, true, vec![]), None));
        assert!(relay.submit_host_event(expected(HostDragPhase::Leave, false, vec![]), None));
    }
}
