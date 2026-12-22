//! Slot arbitration: who wins when two origins write the one clipboard
//! slot. A stale retry from one side must not supersede a newer payload
//! from the other; same-origin and legacy (headerless) posts stay accepted.

use super::fixture::{fixture, http_request, http_request_extra, request};

/// `X-Reims-Origin` plus the causal predecessor.
fn origin(origin: &str, seen: u64) -> String {
    format!("X-Reims-Origin: {origin}\r\nX-Reims-Seen-Id: {seen}\r\n")
}

async fn post_text(fixture: &super::fixture::Fixture, headers: &str, text: &str) -> String {
    request(
        fixture.address,
        &http_request_extra("POST", "/clipboard", headers, text.as_bytes()),
    )
    .await
}

async fn slot_text(fixture: &super::fixture::Fixture) -> String {
    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.contains("200 OK"), "got: {response}");
    response
        .split_once("\r\n\r\n")
        .map_or_else(String::new, |(_, body)| body.to_owned())
}

async fn stats(fixture: &super::fixture::Fixture) -> String {
    request(
        fixture.address,
        &http_request("GET", "/clipboard/stats", b""),
    )
    .await
}

/// A guest retry that predates the host's newer payload (seen < current
/// id) is refused with a 409 and counted; the host payload survives.
#[tokio::test]
async fn a_stale_cross_origin_post_is_refused() {
    let fixture = fixture().await;
    assert!(
        post_text(&fixture, "X-Reims-Origin: host\r\n", "host text")
            .await
            .contains("204 No Content")
    );
    let response = post_text(&fixture, &origin("guest", 0), "guest stale").await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    assert!(response.contains("stale clipboard post"), "got: {response}");
    assert_eq!(slot_text(&fixture).await, "host text");
    let stats = stats(&fixture).await;
    assert!(stats.contains(r#""refused":1"#), "got: {stats}");
    assert!(stats.contains(r#""h2g_text":1"#), "got: {stats}");
    assert!(stats.contains(r#""g2h_text":0"#), "got: {stats}");
}

/// A cross-origin post that has seen the current payload is fresh and
/// wins the slot.
#[tokio::test]
async fn a_fresh_cross_origin_post_is_accepted() {
    let fixture = fixture().await;
    assert!(
        post_text(&fixture, "X-Reims-Origin: host\r\n", "host text")
            .await
            .contains("204 No Content")
    );
    assert!(
        post_text(&fixture, &origin("guest", 1), "guest fresh")
            .await
            .contains("204 No Content")
    );
    assert_eq!(slot_text(&fixture).await, "guest fresh");
    let stats = stats(&fixture).await;
    assert!(stats.contains(r#""refused":0"#), "got: {stats}");
}

/// The same origin is never stale against itself: a sender retrying its
/// own copy is accepted even with an old seen id.
#[tokio::test]
async fn same_origin_posts_are_always_accepted() {
    let fixture = fixture().await;
    assert!(
        post_text(&fixture, &origin("guest", 0), "guest one")
            .await
            .contains("204 No Content")
    );
    assert!(
        post_text(&fixture, &origin("guest", 0), "guest two")
            .await
            .contains("204 No Content")
    );
    assert_eq!(slot_text(&fixture).await, "guest two");
    assert!(stats(&fixture).await.contains(r#""refused":0"#));
}

/// A post with no origin headers is legacy (older senders): always
/// accepted, and it leaves the slot in the legacy state.
#[tokio::test]
async fn legacy_headerless_posts_are_always_accepted() {
    let fixture = fixture().await;
    assert!(
        post_text(&fixture, "X-Reims-Origin: host\r\n", "host text")
            .await
            .contains("204 No Content")
    );
    assert!(
        post_text(&fixture, "", "legacy guest")
            .await
            .contains("204 No Content")
    );
    // The legacy write reset the slot's origin: even a host post with an
    // old seen id is not refused against it.
    assert!(
        post_text(&fixture, &origin("host", 0), "host after legacy")
            .await
            .contains("204 No Content")
    );
    assert_eq!(slot_text(&fixture).await, "host after legacy");
    assert!(stats(&fixture).await.contains(r#""refused":0"#));
}

/// The older launcher-only `X-Reims-Clip-Origin` still classifies as host
/// for both the direction gate and arbitration.
#[tokio::test]
async fn the_legacy_host_header_still_counts_as_host() {
    let fixture = fixture().await;
    assert!(
        post_text(&fixture, "X-Reims-Clip-Origin: host\r\n", "host text")
            .await
            .contains("204 No Content")
    );
    let response = post_text(&fixture, &origin("guest", 0), "guest stale").await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    assert_eq!(slot_text(&fixture).await, "host text");
}
