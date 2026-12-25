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
