//! Live host-drag and guest drag-in relay route tests: token gating, event
//! validation, drop answer and the guest agent's poll/event loop.

use super::fixture::{fixture, http_request, request, request_bytes, response_body};

/// A live engine drag event reaches the bridge's drag-in relay under the
/// drag token, a drop answers the guest's effect, and the guest agent's
/// poll/event routes share the same relay behind the bridge token.
#[tokio::test]
async fn host_drag_live_route_reaches_the_guest_drag_relay() {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let relay = crate::DragInRelay::new();
    let engine_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_engine = engine_events.clone();
    relay.set_host_handler(std::sync::Arc::new(move |event, reply| {
        seen_engine.lock().expect("engine events").push(event.phase);
        if let Some(reply) = reply {
            let _ = reply.send(crate::DragEffect::Copy);
        }
    }));
    let guest_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_guest = guest_events.clone();
    relay.set_guest_sink(std::sync::Arc::new(move |event| {
        seen_guest.lock().expect("guest events").push(event);
    }));
    let config = crate::BridgeConfig::new(0, "secret", share)
        .with_drag_token(Some(String::from("drag-token")))
        .with_drag_in(Some(relay.clone()));
    let server = tokio::spawn(crate::serve_on(listener, config));

    let enter = crate::HostDragEvent {
        session: 5,
        phase: crate::HostDragPhase::Enter,
        display_index: 0,
        norm_x: 0.25,
        norm_y: 0.75,
        in_image: true,
        paths: vec![String::from("C:\\a.txt")],
    };
    let body = serde_json::to_vec(&enter).expect("event json");
    let engine_post = |token: &str, body: &[u8]| {
        let mut raw = format!(
            "POST /host-drag HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(body);
        raw
    };
    let response = request_bytes(address, &engine_post("drag-token", &body)).await;
    assert!(
        String::from_utf8_lossy(&response).contains("204 No Content"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert_eq!(
        *engine_events.lock().expect("engine events"),
        vec![crate::HostDragPhase::Enter]
    );
    let response = request_bytes(address, &engine_post("bridge-token", &body)).await;
    assert!(
        String::from_utf8_lossy(&response).contains("401 Unauthorized"),
        "the bridge token must not post host drags: {}",
        String::from_utf8_lossy(&response)
    );

    let drop = crate::HostDragEvent {
        phase: crate::HostDragPhase::Drop,
        paths: Vec::new(),
        ..enter
    };
    let body = serde_json::to_vec(&drop).expect("drop json");
    let response = request_bytes(address, &engine_post("drag-token", &body)).await;
    assert!(String::from_utf8_lossy(&response).contains("200 OK"));
    assert_eq!(response_body(&response), br#"{"effect":"copy"}"#);

    relay.send_command(crate::DragInCommand::Start {
        id: 1,
        x: 0.5,
        y: 0.5,
        files: vec![String::from(".drag-in/1/a.txt")],
    });
    let response = request(address, &http_request("GET", "/drag-in/poll?wait=1", b"")).await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(
        response.ends_with(r#"{"op":"start","id":1,"x":0.5,"y":0.5,"files":[".drag-in/1/a.txt"]}"#),
        "got: {response}"
    );
    let event = crate::DragInGuestEvent::Ready {
        id: 1,
        x: 0.5,
        y: 0.25,
    };
    let body = serde_json::to_vec(&event).expect("guest event json");
    let response = request(address, &http_request("POST", "/drag-in/event", &body)).await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert_eq!(*guest_events.lock().expect("guest events"), vec![event]);
    server.abort();
}

/// The live host-drag route takes the per-VM drag token alone: the guest
/// bridge token is refused, and a bridge with no drag token answers 503.
#[tokio::test]
async fn host_drag_route_requires_the_host_only_drag_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let relay = crate::DragInRelay::new();
    relay.set_host_handler(std::sync::Arc::new(|_, reply| {
        if let Some(reply) = reply {
            let _ = reply.send(crate::DragEffect::None);
        }
    }));
    let config = crate::BridgeConfig::new(0, "secret", directory.path().join("share"))
        .with_drag_token(Some(String::from("drag-token")))
        .with_drag_in(Some(relay));
    let server = tokio::spawn(crate::serve_on(listener, config));
    let event = crate::HostDragEvent {
        session: 1,
        phase: crate::HostDragPhase::Enter,
        display_index: 0,
        norm_x: 0.5,
        norm_y: 0.5,
        in_image: true,
        paths: vec![String::from("C:\\a.txt")],
    };
    let body = serde_json::to_vec(&event).expect("event json");
    let raw_with = |token: &str| {
        let mut raw = format!(
            "POST /host-drag HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(&body);
        raw
    };
    let response = request_bytes(address, &raw_with("secret")).await;
    assert!(
        String::from_utf8_lossy(&response).contains("401 Unauthorized"),
        "the guest bridge token must not post host drags: {}",
        String::from_utf8_lossy(&response)
    );
    server.abort();

    let fixture = fixture().await;
    let response = request_bytes(fixture.address, &raw_with("secret")).await;
    assert!(
        String::from_utf8_lossy(&response).contains("503 Service Unavailable"),
        "no drag token must disable the route: {}",
        String::from_utf8_lossy(&response)
    );
}

/// One valid host drag event of `phase` for in-process relay submission.
fn host_drag_event(phase: crate::HostDragPhase) -> crate::HostDragEvent {
    crate::HostDragEvent {
        session: 9,
        phase,
        display_index: 0,
        norm_x: 0.25,
        norm_y: 0.75,
        in_image: true,
        paths: if phase == crate::HostDragPhase::Enter {
            vec![String::from("C:\\drop.txt")]
        } else {
            Vec::new()
        },
    }
}

/// In-process submission forwards every valid phase to an installed handler
/// unchanged and carries the handler's drop answer back through the reply
/// channel.
#[tokio::test]
async fn submit_host_event_forwards_valid_events_to_the_handler() {
    let relay = crate::DragInRelay::new();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let handler_seen = std::sync::Arc::clone(&seen);
    relay.set_host_handler(std::sync::Arc::new(move |event, reply| {
        handler_seen.lock().expect("events").push(event);
        if let Some(reply) = reply {
            let _ = reply.send(crate::DragEffect::Copy);
        }
    }));
    let enter = host_drag_event(crate::HostDragPhase::Enter);
    let over = host_drag_event(crate::HostDragPhase::Over);
    let leave = host_drag_event(crate::HostDragPhase::Leave);
    for event in [enter.clone(), over.clone(), leave.clone()] {
        assert!(relay.submit_host_event(event, None));
    }
    let drop = host_drag_event(crate::HostDragPhase::Drop);
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    assert!(relay.submit_host_event(drop.clone(), Some(reply_tx)));
    assert_eq!(
        reply_rx.await.expect("handler answers the drop"),
        crate::DragEffect::Copy
    );
    assert_eq!(
        *seen.lock().expect("events"),
        vec![enter, over, leave, drop]
    );
}

/// Invalid events are refused before the handler, answer `DragEffect::None`
/// on a supplied drop reply and never reach the handler.
#[tokio::test]
async fn submit_host_event_rejects_invalid_events_before_the_handler() {
    let relay = crate::DragInRelay::new();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler_calls = std::sync::Arc::clone(&calls);
    relay.set_host_handler(std::sync::Arc::new(move |_, reply| {
        handler_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(reply) = reply {
            let _ = reply.send(crate::DragEffect::Copy);
        }
    }));
    let mut zero_session = host_drag_event(crate::HostDragPhase::Enter);
    zero_session.session = 0;
    let mut out_of_range = host_drag_event(crate::HostDragPhase::Over);
    out_of_range.norm_x = 1.5;
    let mut not_finite = host_drag_event(crate::HostDragPhase::Over);
    not_finite.norm_y = f64::NAN;
    let mut enter_without_paths = host_drag_event(crate::HostDragPhase::Enter);
    enter_without_paths.paths.clear();
    let mut over_with_paths = host_drag_event(crate::HostDragPhase::Over);
    over_with_paths.paths.push(String::from("C:\\late.txt"));
    let invalid = [
        zero_session,
        out_of_range,
        not_finite,
        enter_without_paths,
        over_with_paths,
    ];
    for event in invalid {
        assert!(!event.is_valid());
        assert!(!relay.submit_host_event(event.clone(), None));
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        assert!(!relay.submit_host_event(event, Some(reply_tx)));
        assert_eq!(
            reply_rx
                .await
                .expect("invalid event still answers the reply"),
            crate::DragEffect::None
        );
    }
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "invalid events must never reach the handler"
    );
}

/// A relay with no handler declines a valid event and answers
/// `DragEffect::None` on any supplied reply.
#[tokio::test]
async fn submit_host_event_without_a_handler_declines_and_answers_none() {
    let relay = crate::DragInRelay::new();
    let enter = host_drag_event(crate::HostDragPhase::Enter);
    assert!(!relay.submit_host_event(enter.clone(), None));
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    assert!(!relay.submit_host_event(enter, Some(reply_tx)));
    assert_eq!(
        reply_rx.await.expect("no handler answers"),
        crate::DragEffect::None
    );
    let (drop_tx, drop_rx) = tokio::sync::oneshot::channel();
    assert!(!relay.submit_host_event(host_drag_event(crate::HostDragPhase::Drop), Some(drop_tx)));
    assert_eq!(
        drop_rx.await.expect("handler-less relay answers"),
        crate::DragEffect::None
    );
}
