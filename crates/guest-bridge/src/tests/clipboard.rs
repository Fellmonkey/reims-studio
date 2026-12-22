//! Clipboard route tests: the legacy text endpoint, typed JSON
//! payloads (text/files/image), policy gates, origin classification,
//! stats and `/clipboard/from-files`. Split out of `tests.rs` to keep
//! every file reviewable.

use super::fixture::{
    fixture, fixture_with_policy, http_request, http_request_extra, request, request_bytes,
    response_body, wait_for_pending,
};
use crate::MAX_CLIPBOARD_IMAGE_BYTES;
use crate::MAX_CLIPBOARD_TEXT_BYTES;
use crate::http::base64_encode;

/// A payload with a valid PNG signature and a distinctive tail.
fn sample_png() -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(b"samplepng");
    png
}

#[tokio::test]
async fn clipboard_round_trips() {
    let fixture = fixture().await;
    let post = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: 5\r\n\r\nhello";
    let response = request(fixture.address, post).await;
    assert!(response.contains("204 No Content"));
    let response = request(
        fixture.address,
        b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.ends_with("hello"));
}

#[tokio::test]
async fn clipboard_json_text_round_trips_and_mirrors_legacy() {
    let fixture = fixture().await;
    let post = http_request(
        "POST",
        "/clipboard.json",
        br#"{"kind":"text","text":"hello json"}"#,
    );
    assert!(
        request(fixture.address, &post)
            .await
            .contains("204 No Content")
    );

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b""),
    )
    .await;
    assert!(response.contains("application/json"), "got: {response}");
    assert!(response.contains(r#""kind":"text""#), "got: {response}");
    assert!(response.contains(r#""id":1"#), "got: {response}");
    assert!(
        response.contains(r#""text":"hello json""#),
        "got: {response}"
    );

    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("hello json"), "got: {response}");

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");

    // Ids are monotonic: the next change gets id 2.
    let post = http_request(
        "POST",
        "/clipboard.json",
        br#"{"kind":"text","text":"second"}"#,
    );
    assert!(
        request(fixture.address, &post)
            .await
            .contains("204 No Content")
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=2\n"), "got: {response:?}");
}

#[tokio::test]
async fn clipboard_json_files_round_trip_with_bytes_and_meta() {
    let fixture = fixture().await;
    let body = format!(
        r#"{{"kind":"files","files":[{{"name":"a.txt","data_base64":"{}"}},{{"name":"b.bin","data_base64":"{}"}}]}}"#,
        base64_encode(b"AAA"),
        base64_encode(&[0, 1, 2, 3]),
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard.json", body.as_bytes()),
        )
        .await
        .contains("204 No Content")
    );

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b""),
    )
    .await;
    assert!(response.contains(r#""kind":"files""#), "got: {response}");
    assert!(response.contains(r#""id":1"#), "got: {response}");
    assert!(
        response.contains(r#"{"name":"a.txt","size":3}"#),
        "got: {response}"
    );
    assert!(
        response.contains(r#"{"name":"b.bin","size":4}"#),
        "got: {response}"
    );
    assert!(!response.contains("data_base64"), "got: {response}");

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with("kind=files\nid=1\nname=a.txt\nsize=3\nname=b.bin\nsize=4\n"),
        "got: {response:?}"
    );

    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/bytes/1/a.txt", b""),
    )
    .await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 OK"),
        "got: {response:?}"
    );
    assert_eq!(response_body(&response), b"AAA");

    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/bytes/1/b.bin", b""),
    )
    .await;
    assert_eq!(response_body(&response), &[0, 1, 2, 3]);

    // Wrong id and unknown name are both 404, never another payload's bytes.
    for path in [
        "/clipboard/bytes/0/a.txt",
        "/clipboard/bytes/2/a.txt",
        "/clipboard/bytes/1/missing.txt",
    ] {
        let response = request(fixture.address, &http_request("GET", path, b"")).await;
        assert!(
            response.contains("404 Not Found"),
            "{path}: got: {response}"
        );
    }

    // The legacy endpoint reads files payloads as empty.
    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("\r\n\r\n"), "got: {response:?}");
}

#[tokio::test]
async fn clipboard_image_json_and_raw_round_trip_and_signature_checks() {
    let fixture = fixture().await;
    let png = sample_png();
    let body = format!(
        r#"{{"kind":"image","png_base64":"{}"}}"#,
        base64_encode(&png)
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard.json", body.as_bytes()),
        )
        .await
        .contains("204 No Content")
    );

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b""),
    )
    .await;
    assert!(response.contains(r#""kind":"image""#), "got: {response}");
    assert!(
        response.contains(r#""mime":"image/png""#),
        "got: {response}"
    );
    assert!(
        response.contains(&format!(r#""size":{}"#, png.len())),
        "got: {response}"
    );

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with(&format!("kind=image\nid=1\nsize={}\n", png.len())),
        "got: {response:?}"
    );

    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/image", b""),
    )
    .await;
    assert_eq!(response_body(&response), png.as_slice());

    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("\r\n\r\n"), "got: {response:?}");

    // Raw PNG POST replaces the image with the next monotonic id.
    let mut other = sample_png();
    other.extend_from_slice(b"v2");
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard/image", &other),
        )
        .await
        .contains("204 No Content")
    );
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/image", b""),
    )
    .await;
    assert_eq!(response_body(&response), other.as_slice());
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.contains("id=2\n"), "got: {response:?}");

    // Bad signatures are rejected on both image endpoints.
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/image", b"not a png at all"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let body = format!(
        r#"{{"kind":"image","png_base64":"{}"}}"#,
        base64_encode(b"not a png at all")
    );
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard.json", body.as_bytes()),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");

    // Rejections left the previous image untouched.
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/image", b""),
    )
    .await;
    assert_eq!(response_body(&response), other.as_slice());
}

#[tokio::test]
async fn clipboard_image_endpoint_is_404_for_text_payloads() {
    let fixture = fixture().await;
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"plain"),
        )
        .await
        .contains("204 No Content")
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/image", b""),
    )
    .await;
    assert!(response.contains("404 Not Found"), "got: {response}");
}

#[tokio::test]
async fn legacy_post_clears_typed_payloads_to_text() {
    let fixture = fixture().await;
    let body = format!(
        r#"{{"kind":"files","files":[{{"name":"a.txt","data_base64":"{}"}}]}}"#,
        base64_encode(b"AAA")
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard.json", body.as_bytes()),
        )
        .await
        .contains("204 No Content")
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"plain text"),
        )
        .await
        .contains("204 No Content")
    );

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=2\n"), "got: {response:?}");
    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("plain text"), "got: {response}");
    // The old files id no longer resolves.
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/bytes/1/a.txt", b""),
    )
    .await;
    assert!(response.contains("404 Not Found"), "got: {response}");
}

#[tokio::test]
async fn clipboard_oversize_is_rejected_never_truncated() {
    let fixture = fixture().await;
    // Legacy text one byte over the cap.
    let big_text = vec![b'x'; MAX_CLIPBOARD_TEXT_BYTES + 1];
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", &big_text),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
    // Nothing was stored: the previous (empty) text still reads back.
    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("\r\n\r\n"), "got: {response:?}");

    // JSON text over the cap.
    let body = format!(
        r#"{{"kind":"text","text":"{}"}}"#,
        "y".repeat(MAX_CLIPBOARD_TEXT_BYTES + 1)
    );
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard.json", body.as_bytes()),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );

    // Raw image one byte over the cap (valid signature, so size is the
    // only reason to reject).
    let mut big_image = sample_png();
    big_image.resize(MAX_CLIPBOARD_IMAGE_BYTES + 1, 0);
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/image", &big_image),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
}

#[tokio::test]
async fn clipboard_bad_names_base64_and_kinds_are_rejected() {
    let fixture = fixture().await;
    for name in [
        "../evil.txt".to_string(),
        "a/b.txt".to_string(),
        "a\\b.txt".to_string(),
        String::new(),
        ".".to_string(),
        "..".to_string(),
        " lead.txt".to_string(),
        "trail.txt ".to_string(),
        "trail.".to_string(),
        "a:b.txt".to_string(),
        "a".repeat(256),
    ] {
        let body = format!(
            r#"{{"kind":"files","files":[{{"name":{},"data_base64":"{}"}}]}}"#,
            serde_json::to_string(&name).expect("name json"),
            base64_encode(b"AAA"),
        );
        let response = request(
            fixture.address,
            &http_request("POST", "/clipboard.json", body.as_bytes()),
        )
        .await;
        assert!(
            response.contains("400 Bad Request"),
            "{name:?} was not rejected: {response}"
        );
    }

    // Internal spaces are accepted (real file names have them); only
    // edge spaces are rejected above.
    let body = format!(
        r#"{{"kind":"files","files":[{{"name":{},"data_base64":"{}"}}]}}"#,
        serde_json::to_string("with space.txt").expect("name json"),
        base64_encode(b"AAA"),
    );
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard.json", body.as_bytes()),
    )
    .await;
    assert!(
        response.contains("204 No Content"),
        "spaced name was not accepted: {response}"
    );

    for body in [
        br#"{"kind":"files","files":[{"name":"a.txt","data_base64":"not base64!"}]}"#.to_vec(),
        br#"{"kind":"files","files":[{"name":"a.txt","data_base64":"YWI"}]}"#.to_vec(),
        br#"{"kind":"mystery"}"#.to_vec(),
        br#"{"kind":"text"}"#.to_vec(),
        br#"{"kind":"image","png_base64":123}"#.to_vec(),
        b"this is not json".to_vec(),
    ] {
        let response = request(
            fixture.address,
            &http_request("POST", "/clipboard.json", &body),
        )
        .await;
        assert!(
            response.contains("400 Bad Request"),
            "{} was not rejected: {response}",
            String::from_utf8_lossy(&body)
        );
    }
}

#[tokio::test]
async fn clipboard_ack_round_trips() {
    let fixture = fixture().await;
    let response = request(fixture.address, &http_request("GET", "/clipboard/ack", b"")).await;
    assert!(response.ends_with('0'), "got: {response:?}");

    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard/ack", b"42\n"),
        )
        .await
        .contains("204 No Content")
    );
    let response = request(fixture.address, &http_request("GET", "/clipboard/ack", b"")).await;
    assert!(response.ends_with("42"), "got: {response:?}");

    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/ack", b"not-a-number"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let response = request(fixture.address, &http_request("GET", "/clipboard/ack", b"")).await;
    assert!(response.ends_with("42"), "got: {response:?}");
}

#[tokio::test]
async fn disabled_policy_answers_503_with_retry_after() {
    use reims_core::contracts::ClipboardPolicy;
    let (fixture, _handle) = fixture_with_policy(ClipboardPolicy {
        enabled: false,
        ..ClipboardPolicy::default()
    })
    .await;
    // Writes and reads alike are refused while disabled.
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", b"nope"),
    )
    .await;
    assert!(
        response.contains("503 Service Unavailable"),
        "got: {response}"
    );
    assert!(response.contains("Retry-After: 5"), "got: {response}");
    for path in [
        "/clipboard",
        "/clipboard/meta",
        "/clipboard.json",
        "/clipboard/meta?since=0&wait=0",
        "/clipboard/image",
        "/clipboard/bytes/1/a.txt",
    ] {
        let response = request(fixture.address, &http_request("GET", path, b"")).await;
        assert!(
            response.contains("503 Service Unavailable"),
            "{path}: got: {response}"
        );
    }
    // The refused writes counted as policy errors; stats stays readable.
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/stats", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains(r#""errors":7"#), "got: {response}");
}

#[tokio::test]
async fn forbidden_kind_post_is_403_and_slot_revokes_on_observe() {
    use reims_core::contracts::ClipboardPolicy;
    // Files sync off: a files post is refused and changes nothing.
    let (fixture, _handle) = fixture_with_policy(ClipboardPolicy::default()).await;
    let body = format!(
        r#"{{"kind":"files","files":[{{"name":"a.txt","data_base64":"{}"}}]}}"#,
        base64_encode(b"AAA")
    );
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard.json", body.as_bytes()),
    )
    .await;
    assert!(response.contains("403 Forbidden"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=0\n"), "got: {response:?}");

    // A files payload stored while allowed is revoked to empty text
    // (fresh id) when the kind is switched off and next observed.
    let (fixture, handle) = fixture_with_policy(ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    })
    .await;
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard.json", body.as_bytes()),
        )
        .await
        .contains("204 No Content")
    );
    *handle.write().expect("policy lock") = ClipboardPolicy::default();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with("kind=text\nid=2\n"),
        "revoked slot reads as fresh empty text: {response:?}"
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b""),
    )
    .await;
    assert!(response.contains(r#""kind":"text""#), "got: {response}");
    assert!(response.contains(r#""id":2"#), "got: {response}");
    assert!(response.contains(r#""text":"""#), "got: {response}");
}

#[tokio::test]
async fn origin_header_classifies_the_write_direction() {
    use reims_core::contracts::{ClipboardDirection, ClipboardPolicy};
    let host_origin = "X-Reims-Clip-Origin: host\r\n";
    // Host-to-guest only: the agent (no header) may not write, the host
    // (header) may, and reads stay ungated by direction.
    let (fixture, _handle) = fixture_with_policy(ClipboardPolicy {
        direction: ClipboardDirection::HostToGuest,
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    })
    .await;
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", b"from-guest"),
    )
    .await;
    assert!(response.contains("403 Forbidden"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request_extra("POST", "/clipboard", host_origin, b"from-host"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("from-host"), "got: {response}");

    // Guest-to-host only: the mirror image.
    let (fixture, _handle) = fixture_with_policy(ClipboardPolicy {
        direction: ClipboardDirection::GuestToHost,
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    })
    .await;
    let response = request(
        fixture.address,
        &http_request_extra("POST", "/clipboard", host_origin, b"from-host"),
    )
    .await;
    assert!(response.contains("403 Forbidden"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", b"from-guest"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
}

#[tokio::test]
async fn clipboard_stats_count_posts_acks_and_errors_without_content() {
    let fixture = fixture().await;
    let host_origin = "X-Reims-Clip-Origin: host\r\n";
    // One host-origin text post, one guest text post, one guest image.
    assert!(
        request(
            fixture.address,
            &http_request_extra(
                "POST",
                "/clipboard.json",
                host_origin,
                br#"{"kind":"text","text":"secret-host-text"}"#,
            ),
        )
        .await
        .contains("204 No Content")
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"secret-guest-text"),
        )
        .await
        .contains("204 No Content")
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard/image", &sample_png()),
        )
        .await
        .contains("204 No Content")
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard/ack", b"3"),
        )
        .await
        .contains("204 No Content")
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/stats", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    for needle in [
        r#""h2g_text":1"#,
        r#""g2h_text":1"#,
        r#""g2h_image":1"#,
        r#""acks":1"#,
        r#""errors":0"#,
    ] {
        assert!(response.contains(needle), "{needle} missing: {response}");
    }
    // Counters only: no payload content ever leaves through stats.
    assert!(!response.contains("secret-host-text"), "got: {response}");
    assert!(!response.contains("secret-guest-text"), "got: {response}");
    // The token is required here too.
    let response = request(
        fixture.address,
        b"GET /clipboard/stats HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");
}

#[tokio::test]
async fn clipboard_from_files_reads_share_dir_files() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join("a.txt"), b"first file")
        .await
        .expect("a.txt");
    tokio::fs::write(fixture.share.join("b.txt"), b"second")
        .await
        .expect("b.txt");

    // The client-chosen id=70 is accepted on the wire but ignored: the
    // bridge assigns the monotonic id itself and returns it as the
    // response body, and the meta body advertises each file's size.
    let body = b"id=70\nname=a.txt\nname=b.txt\n";
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/from-files", body),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert_eq!(response_body(response.as_bytes()), b"1");

    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.contains("method=copy\nname=a.txt\nsize=10\n"),
        "got: {response:?}"
    );
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/bytes/1/a.txt", b""),
    )
    .await;
    assert_eq!(response_body(&response), b"first file");

    // Server-assigned ids continue monotonically across endpoints.
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"after"),
        )
        .await
        .contains("204 No Content")
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=2\n"), "got: {response:?}");

    // A missing file is a 404 and a traversal name a 400; neither changes
    // the current payload.
    let response = request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard/from-files",
            b"id=72\nname=missing.txt\n",
        ),
    )
    .await;
    assert!(response.contains("404 Not Found"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/from-files", b"id=72\nname=../secret\n"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=2\n"), "got: {response:?}");

    // Names with internal spaces round-trip exactly: verbatim in meta
    // lines, percent-encoded in the bytes URL.
    tokio::fs::write(fixture.share.join("a spaced file.txt"), b"spaced")
        .await
        .expect("spaced file");
    let response = request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard/from-files",
            b"id=73\nname=a spaced file.txt\n",
        ),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert_eq!(response_body(response.as_bytes()), b"3");
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with("name=a spaced file.txt\nsize=6\n"),
        "got: {response:?}"
    );
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/bytes/3/a%20spaced%20file.txt", b""),
    )
    .await;
    assert_eq!(response_body(&response), b"spaced");

    // Unicode guest names travel the whole portal path: percent-encoded
    // into /files, registered by their decoded name (no id= line at
    // all), advertised verbatim in meta, fetched percent-encoded.
    let portal_name = "clip-9-отчёт (1).pdf";
    let encoded_portal = crate::percent_encode_segment(portal_name);
    let response = request(
        fixture.address,
        &http_request("POST", &format!("/files/{encoded_portal}"), b"unicode"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let body = format!("name={portal_name}\n");
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/from-files", body.as_bytes()),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert_eq!(response_body(response.as_bytes()), b"4");
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with(&format!(
            "kind=files\nid=4\nmethod=copy\nname={portal_name}\nsize=7\n"
        )),
        "got: {response:?}"
    );
    let encoded_bytes = crate::percent_encode_segment(portal_name);
    let response = request_bytes(
        fixture.address,
        &http_request("GET", &format!("/clipboard/bytes/4/{encoded_bytes}"), b""),
    )
    .await;
    assert_eq!(response_body(&response), b"unicode");
}

/// A confirmed paste must not confirm a later one that reuses its
/// sequence (the agent's persisted counter can restart): staging clears
/// the completion record, so the new `/input/paste` waits for a real
/// press instead of returning `200` instantly.
#[tokio::test]
async fn a_new_staged_paste_does_not_inherit_the_previous_completion() {
    let fixture = fixture().await;
    // Complete seq 7 once.
    let address = fixture.address;
    let first =
        tokio::spawn(
            async move { request(address, &http_request("POST", "/input/paste", b"7")).await },
        );
    wait_for_pending(fixture.address, b"7").await;
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"7:presser-a"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"7:presser-a"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(first.await.expect("first paste task").contains("200 OK"));

    // Stage 7 again: the old completion must not confirm it.
    let address = fixture.address;
    let second =
        tokio::spawn(
            async move { request(address, &http_request("POST", "/input/paste", b"7")).await },
        );
    wait_for_pending(fixture.address, b"7").await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !second.is_finished(),
        "a recycled sequence must wait for a new press"
    );
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"7:presser-b"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"7:presser-b"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(second.await.expect("second paste task").contains("200 OK"));
}
