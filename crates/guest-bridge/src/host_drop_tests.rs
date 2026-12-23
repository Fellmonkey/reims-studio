//! Host-drop route tests: token gating, payload validation, the
//! drain endpoint and the queue cap. Split out of `tests.rs` to
//! keep both files reviewable.

use crate::tests::{Fixture, fixture, http_request, request, response_body};
use crate::{BridgeConfig, serve_on};
use std::path::PathBuf;

/// A fixture whose config carries a host-drop token (`drop-secret`);
/// the guest bridge token stays `secret`, so the two credentials are
/// exercised independently.
async fn fixture_with_drop_token() -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = BridgeConfig::new(0, "secret", share.clone())
        .with_drop_token(Some(String::from("drop-secret")));
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _directory: directory,
        address,
        server,
        tools: share
            .parent()
            .expect("share has a parent")
            .join("guest-tools"),
        share,
        extra: PathBuf::from("unused"),
        readonly: PathBuf::from("unused"),
    }
}

/// One `POST /host-drop` request authorized with `token` as a Bearer
/// credential.
fn host_drop_request(token: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "POST /host-drop HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

/// One `GET /host-drop-events` request authorized with `token` as a
/// Bearer credential (the host drains with the drop token).
fn host_drop_events_request(token: &str) -> Vec<u8> {
    format!(
        "GET /host-drop-events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
    )
    .into_bytes()
}

/// One valid drop report body with the given per-field overrides baked
/// into the JSON text by the caller.
fn drop_body(display_index: u32, paths_json: &str) -> Vec<u8> {
    format!(
        r#"{{"display_index":{display_index},"norm_x":0.5,"norm_y":0.25,"in_image":true,"paths":{paths_json}}}"#
    )
    .into_bytes()
}
#[tokio::test]
async fn host_drop_without_configured_token_is_503() {
    // The default fixture configures no drop token: the route exists
    // but the feature is off, whatever credential is presented.
    let fixture = fixture().await;
    for token in ["drop-secret", "secret"] {
        let response = request(
            fixture.address,
            &host_drop_request(token, &drop_body(0, r#"["C:/a.txt"]"#)),
        )
        .await;
        assert!(
            response.contains("503 Service Unavailable"),
            "{token}: got: {response}"
        );
    }
}

#[tokio::test]
async fn host_drop_wrong_token_is_401_including_the_guest_token() {
    let fixture = fixture_with_drop_token().await;
    // A wrong drop credential, the *guest bridge* token (separate
    // secret by design), and no credential at all are all refused,
    // and nothing queues.
    for token in ["wrong", "secret"] {
        let response = request(
            fixture.address,
            &host_drop_request(token, &drop_body(0, r#"["C:/a.txt"]"#)),
        )
        .await;
        assert!(
            response.contains("401 Unauthorized"),
            "{token}: got: {response}"
        );
    }
    let response = request(
        fixture.address,
        b"POST /host-drop HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");

    let response = request(
        fixture.address,
        &http_request("GET", "/host-drop-events", b""),
    )
    .await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");

    // The drain is host-only: the guest bridge token is refused, the
    // drop token drains (nothing queued yet).
    let response = request(fixture.address, &host_drop_events_request("secret")).await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");
    let response = request(fixture.address, &host_drop_events_request("drop-secret")).await;
    assert!(response.ends_with("[]"), "got: {response:?}");
}

#[tokio::test]
async fn host_drop_valid_post_queues_and_events_drain_once() {
    let fixture = fixture_with_drop_token().await;
    let body = drop_body(2, r#"["C:/Users/me/a.txt","C:/Users/me/b.txt"]"#);
    let response = request(fixture.address, &host_drop_request("drop-secret", &body)).await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // The drain is authorized by the drop token, like the post.
    let response = request(fixture.address, &host_drop_events_request("drop-secret")).await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains(r#""display_index":2"#), "got: {response}");
    assert!(response.contains(r#""norm_x":0.5"#), "got: {response}");
    assert!(response.contains(r#""norm_y":0.25"#), "got: {response}");
    assert!(response.contains(r#""in_image":true"#), "got: {response}");
    assert!(
        response.contains(r#""C:/Users/me/a.txt""#),
        "got: {response}"
    );

    // Drained: a second poll is empty.
    let response = request(fixture.address, &host_drop_events_request("drop-secret")).await;
    assert!(response.ends_with("[]"), "got: {response:?}");

    // The events drain never accepts the guest bridge token.
    let response = request(fixture.address, &host_drop_events_request("secret")).await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");
    let response = request(
        fixture.address,
        b"GET /host-drop-events HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");
}

#[tokio::test]
async fn host_drop_validation_rejects_bad_bodies() {
    let fixture = fixture_with_drop_token().await;
    let cases: Vec<Vec<u8>> = vec![
        // Not JSON at all.
        b"not json".to_vec(),
        // Unknown field (deny_unknown_fields).
        br#"{"display_index":0,"norm_x":0.5,"norm_y":0.5,"in_image":true,"paths":["C:/a"],"extra":1}"#
            .to_vec(),
        // Missing field.
        br#"{"display_index":0,"norm_x":0.5,"norm_y":0.5,"in_image":true}"#.to_vec(),
        // Wrong types.
        br#"{"display_index":"0","norm_x":0.5,"norm_y":0.5,"in_image":true,"paths":["C:/a"]}"#
            .to_vec(),
        // norm outside [0,1] on both axes and both sides.
        br#"{"display_index":0,"norm_x":1.5,"norm_y":0.5,"in_image":true,"paths":["C:/a"]}"#
            .to_vec(),
        br#"{"display_index":0,"norm_x":0.5,"norm_y":-0.1,"in_image":true,"paths":["C:/a"]}"#
            .to_vec(),
        // 1e999 overflows f64 to infinity: not finite.
        br#"{"display_index":0,"norm_x":1e999,"norm_y":0.5,"in_image":true,"paths":["C:/a"]}"#
            .to_vec(),
        // No paths, an empty path, and 65 paths.
        br#"{"display_index":0,"norm_x":0.5,"norm_y":0.5,"in_image":true,"paths":[]}"#.to_vec(),
        br#"{"display_index":0,"norm_x":0.5,"norm_y":0.5,"in_image":true,"paths":[""]}"#.to_vec(),
        {
            let paths: Vec<String> = (0..65).map(|index| format!(r#""C:/f{index}""#)).collect();
            drop_body(0, &format!("[{}]", paths.join(",")))
        },
        // Non-UTF-8 body.
        vec![0xff, 0xfe, 0x7b],
    ];
    for body in &cases {
        let response = request(fixture.address, &host_drop_request("drop-secret", body)).await;
        assert!(
            response.contains("400 Bad Request"),
            "{}: got: {response}",
            String::from_utf8_lossy(body)
        );
    }

    // Boundary values pass: norm exactly 0 and 1, and exactly 64 paths.
    let paths: Vec<String> = (0..64).map(|index| format!(r#""C:/f{index}""#)).collect();
    let edge = format!(
        r#"{{"display_index":0,"norm_x":0,"norm_y":1,"in_image":false,"paths":[{}]}}"#,
        paths.join(",")
    );
    let response = request(
        fixture.address,
        &host_drop_request("drop-secret", edge.as_bytes()),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // Only the valid boundary post queued; every rejection stored nothing.
    let response = request(fixture.address, &host_drop_events_request("drop-secret")).await;
    let drained: Vec<crate::DropEvent> =
        serde_json::from_slice(response_body(response.as_bytes())).expect("drained events");
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].paths.len(), 64);
}

#[tokio::test]
async fn host_drop_oversized_body_is_413() {
    let fixture = fixture_with_drop_token().await;
    // One byte over the 256 KiB cap, shaped like a valid report with a
    // huge path list entry so size is the only refusal reason.
    let mut body = drop_body(0, r#"["C:/a"]"#);
    body.resize(crate::MAX_HOST_DROP_BYTES + 1, b' ');
    let response = request(fixture.address, &host_drop_request("drop-secret", &body)).await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
}

#[tokio::test]
async fn host_drop_queue_caps_at_32_dropping_the_oldest() {
    let fixture = fixture_with_drop_token().await;
    for index in 0..33_u32 {
        let response = request(
            fixture.address,
            &host_drop_request("drop-secret", &drop_body(index, r#"["C:/a.txt"]"#)),
        )
        .await;
        assert!(response.contains("204 No Content"), "got: {response}");
    }
    let response = request(fixture.address, &host_drop_events_request("drop-secret")).await;
    let drained: Vec<crate::DropEvent> =
        serde_json::from_slice(response_body(response.as_bytes())).expect("drained events");
    assert_eq!(drained.len(), crate::MAX_HOST_DROP_QUEUE);
    // The oldest report (display_index 0) was dropped past the cap.
    assert_eq!(drained.first().expect("first").display_index, 1);
    assert_eq!(drained.last().expect("last").display_index, 32);
}

#[tokio::test]
async fn host_drop_events_requires_the_drop_token() {
    let fixture = fixture_with_drop_token().await;
    // The guest bridge token and no credential at all are refused.
    for raw in [
        host_drop_events_request("secret"),
        b"GET /host-drop-events HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec(),
    ] {
        let response = request(fixture.address, &raw).await;
        assert!(response.contains("401 Unauthorized"), "got: {response}");
    }
    // The drop token drains (empty queue).
    let response = request(fixture.address, &host_drop_events_request("drop-secret")).await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("[]"), "got: {response}");
    // Without a configured drop token the route is disabled, whatever is
    // presented (an empty configured token is treated the same way).
    for token in [None, Some(String::new())] {
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path().join("share");
        let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
            .await
            .expect("bind");
        let config = BridgeConfig::new(0, "secret", share).with_drop_token(token.clone());
        let server = tokio::spawn(serve_on(listener, config));
        let response = request(address, &host_drop_events_request("drop-secret")).await;
        assert!(
            response.contains("503 Service Unavailable"),
            "{token:?}: got: {response}"
        );
        server.abort();
    }
}

#[test]
fn drop_event_validation_units() {
    let valid = crate::DropEvent {
        display_index: 0,
        norm_x: 0.0,
        norm_y: 1.0,
        in_image: false,
        paths: vec![String::from("C:/a.txt")],
    };
    assert!(valid.is_valid());
    for bad in [
        crate::DropEvent {
            norm_x: f64::NAN,
            ..valid.clone()
        },
        crate::DropEvent {
            norm_y: f64::INFINITY,
            ..valid.clone()
        },
        crate::DropEvent {
            norm_x: -f64::EPSILON,
            ..valid.clone()
        },
        crate::DropEvent {
            paths: Vec::new(),
            ..valid.clone()
        },
        crate::DropEvent {
            paths: vec![String::new()],
            ..valid.clone()
        },
    ] {
        assert!(!bad.is_valid(), "{bad:?} was accepted");
    }
}
