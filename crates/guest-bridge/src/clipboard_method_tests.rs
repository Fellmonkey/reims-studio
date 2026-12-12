//! Clipboard transfer-method tests: the poster-named `method`
//! rides both meta shapes, the legacy `drop` spelling normalizes
//! to `drag`, and method-less payloads (older peers) carry none.
//! Split out of `tests.rs` to keep both files reviewable.

use crate::ClipboardKind;
use crate::ClipboardMeta;
use crate::ClipboardMethod;
use crate::http::base64_encode;
use crate::tests::{fixture, http_request, request};

/// The poster-named transfer method rides both meta shapes; the
/// legacy `drop` spelling normalizes to `drag`, an unknown spelling
/// is dropped (never a refused payload), and a payload posted
/// without a method carries none at all (older peers).
#[tokio::test]
async fn clipboard_method_rides_both_meta_shapes_and_normalizes_drop() {
    let fixture = fixture().await;
    let body = format!(
        r#"{{"kind":"files","method":"drop","files":[{{"name":"a.txt","data_base64":"{}"}}]}}"#,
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
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b""),
    )
    .await;
    assert!(response.contains(r#""method":"drag""#), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with("kind=files\nid=1\nmethod=drag\nname=a.txt\nsize=3\n"),
        "got: {response:?}"
    );

    // An unknown method spelling never refuses the payload; it just
    // reads as absent in both meta shapes.
    let body = format!(
        r#"{{"kind":"files","method":"teleport","files":[{{"name":"b.txt","data_base64":"{}"}}]}}"#,
        base64_encode(b"BB")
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
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with("kind=files\nid=2\nname=b.txt\nsize=2\n"),
        "got: {response:?}"
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json", b""),
    )
    .await;
    assert!(!response.contains("method"), "got: {response}");

    // The legacy text endpoint takes the method from its header.
    let raw = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nX-Reims-Clip-Method: copy\r\nContent-Length: 5\r\n\r\nhello";
    assert!(
        request(fixture.address, raw)
            .await
            .contains("204 No Content")
    );
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with("kind=text\nid=3\nmethod=copy\n"),
        "got: {response:?}"
    );
}

#[test]
fn clipboard_method_wire_spellings_round_trip() {
    for (wire, method) in [
        ("drag", ClipboardMethod::Drag),
        ("drop", ClipboardMethod::Drag),
        ("copy", ClipboardMethod::Copy),
        ("typing", ClipboardMethod::Typing),
    ] {
        assert_eq!(ClipboardMethod::from_wire(wire), Some(method), "{wire}");
    }
    assert_eq!(ClipboardMethod::from_wire("teleport"), None);
    assert_eq!(ClipboardMethod::Drag.as_str(), "drag");
    // A meta body written before the field existed still parses.
    let meta: ClipboardMeta =
        serde_json::from_str(r#"{"kind":"text","id":7,"text":"hi"}"#).expect("legacy meta");
    assert_eq!(meta.method, None);
    let meta = serde_json::to_string(&ClipboardMeta {
        kind: ClipboardKind::Text,
        id: 7,
        text: Some(String::from("hi")),
        files: Vec::new(),
        size: None,
        mime: None,
        method: None,
    })
    .expect("serialize");
    assert!(!meta.contains("method"), "None is omitted: {meta}");
}
