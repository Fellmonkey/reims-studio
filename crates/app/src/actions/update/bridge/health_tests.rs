//! Bridge-health hysteresis: one lost loopback probe is not an outage.

use crate::Message;
use crate::test_support::test_studio;
use crate::update;

/// Consecutive failed probes that mean an outage (kept in step with the
/// production threshold; the tests only observe `healthy`, not the field).
const FAILURES: u32 = 3;

/// The guest agent's connection storm on this host is documented to lose
/// short loopback connects to Windows ephemeral-port collisions while the
/// bridge is up and serving. A single failed probe must not clear the
/// session (every bridge poll stops until the next probe).
#[test]
fn a_single_failed_probe_keeps_the_bridge_session() {
    let (_root, mut studio) = test_studio();
    studio.bridge.healthy = true;
    let _ = update(&mut studio, Message::BridgeHealth(false));
    assert!(
        studio.bridge.healthy,
        "one transient probe failure must not report the bridge down"
    );
}

/// Sustained failures are a real outage: after the threshold the session is
/// reported down so the UI stops claiming a live bridge.
#[test]
fn consecutive_failed_probes_report_the_bridge_down() {
    let (_root, mut studio) = test_studio();
    studio.bridge.healthy = true;
    for _ in 0..FAILURES {
        let _ = update(&mut studio, Message::BridgeHealth(false));
    }
    assert!(
        !studio.bridge.healthy,
        "{FAILURES} consecutive failures are an outage"
    );
}

/// A success between two failures proves the listener answered, so the
/// count starts over instead of accumulating across the whole session.
#[test]
fn a_successful_probe_resets_the_failure_count() {
    let (_root, mut studio) = test_studio();
    studio.bridge.healthy = true;
    for _ in 0..FAILURES - 1 {
        let _ = update(&mut studio, Message::BridgeHealth(false));
    }
    let _ = update(&mut studio, Message::BridgeHealth(true));
    for _ in 0..FAILURES - 1 {
        let _ = update(&mut studio, Message::BridgeHealth(false));
    }
    assert!(
        studio.bridge.healthy,
        "failures before a success must not count towards the next outage"
    );
}
