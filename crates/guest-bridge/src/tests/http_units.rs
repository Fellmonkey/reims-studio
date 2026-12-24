//! HTTP endpoint and pure-unit tests: health/bootstrap/token gating,
//! the files portal, header/body caps, name validation, base64/date
//! units, and the misc agent endpoints (network report, input queue,
//! staged paste, active window). Split out of `tests.rs` to keep every
//! file reviewable.

use super::fixture::{
    fixture, http_request, request, request_bytes, response_body, wait_for_pending,
};
use crate::BridgeError;
use crate::MAX_BODY_BYTES;
use crate::MAX_CLIPBOARD_FILES_BYTES;
use crate::MAX_HEADER_BYTES;
use crate::http::{
    authorized, base64_decode, base64_decode_strict, base64_encode, bearer, header_value,
    http_date, parse_request_line,
};
use crate::is_valid_clipboard_name;
use reims_core::contracts::is_safe_name;
use std::net::SocketAddr;

#[tokio::test]
async fn health_is_public() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"));
    assert!(response.ends_with("ok"));
}

#[tokio::test]
async fn bootstrap_script_is_public() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.tools)
        .await
        .expect("tools dir");
    tokio::fs::write(fixture.tools.join("install.sh"), b"echo bootstrap")
        .await
        .expect("write script");
    let response = request(
        fixture.address,
        b"GET /bootstrap HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"));
    assert!(response.ends_with("echo bootstrap"));
}

/// The tools payload is served from the host-only `guest-tools` root, never
/// from the guest-writable share: the same file name in the share is not
/// what `/tools` or `/bootstrap` answer, and the share's copy is not
/// reachable as a tools alias.
#[tokio::test]
async fn bootstrap_requires_the_install_secret_when_configured() {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let tools = directory.path().join("guest-tools");
    tokio::fs::create_dir_all(&tools).await.expect("tools");
    tokio::fs::write(tools.join("install.sh"), b"echo gated")
        .await
        .expect("write script");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = crate::BridgeConfig::new(0, "secret", share)
        .with_tools_dir(tools)
        .with_install_secret(Some(String::from("abc123")));
    let server = tokio::spawn(crate::serve_on(listener, config));
    for target in [
        "/bootstrap",
        "/bootstrap?secret=",
        "/bootstrap?secret=wrong",
        "/bootstrap?other=abc123",
    ] {
        let response = request(address, &http_request("GET", target, b"")).await;
        assert!(
            response.contains("401 Unauthorized"),
            "{target}: got: {response}"
        );
    }
    let response = request(
        address,
        &http_request("GET", "/bootstrap?secret=abc123", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("echo gated"));
    server.abort();
}

#[tokio::test]
async fn reims_install_script_is_public_and_404s_when_absent() {
    let fixture = fixture().await;
    let missing = request(
        fixture.address,
        b"GET /reims-install HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(missing.contains("404 Not Found"), "{missing}");
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join("reims-install.sh"), b"echo install")
        .await
        .expect("write script");
    let response = request(
        fixture.address,
        b"GET /reims-install HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"));
    assert!(response.ends_with("echo install"));
}

#[tokio::test]
async fn token_is_required() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("401 Unauthorized"));
}

#[tokio::test]
async fn network_report_round_trips_and_needs_the_token() {
    let fixture = fixture().await;
    // Nothing reported yet reads as an empty report, not an error.
    let response = request(
        fixture.address,
        b"GET /network HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"), "{response}");
    assert!(response.ends_with("\r\n\r\n"), "{response:?}");

    // The report is opaque name=value text: keys the bridge does not know
    // (the agent's own agent_impl/agent_version identity, and any future
    // key a newer agent may add) must round-trip verbatim.
    let report =
        b"en0=10.0.2.15\ngateway=10.0.2.2\nagent_impl=sh\nagent_version=2026.12.12\nfuture_key=whatever\n";
    let mut post = format!(
        "POST /network HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
         Content-Length: {}\r\n\r\n",
        report.len()
    )
    .into_bytes();
    post.extend_from_slice(report);
    assert!(
        request(fixture.address, &post)
            .await
            .contains("204 No Content")
    );
    let response = request(
        fixture.address,
        b"GET /network HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(
        response.ends_with(
            "en0=10.0.2.15\ngateway=10.0.2.2\nagent_impl=sh\nagent_version=2026.12.12\nfuture_key=whatever\n"
        ),
        "{response:?}"
    );

    let mut wrong = format!(
        "POST /network HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\
         Content-Length: {}\r\n\r\n",
        report.len()
    )
    .into_bytes();
    wrong.extend_from_slice(report);
    assert!(
        request(fixture.address, &wrong)
            .await
            .contains("401 Unauthorized")
    );
}

#[tokio::test]
async fn files_upload_and_download() {
    let fixture = fixture().await;
    let post = b"POST /files/note.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: 7\r\n\r\ncontent";
    assert!(
        request(fixture.address, post)
            .await
            .contains("204 No Content")
    );
    assert_eq!(
        tokio::fs::read(fixture.share.join("note.txt"))
            .await
            .expect("uploaded file"),
        b"content"
    );
    let response = request(
        fixture.address,
        b"GET /files/note.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.ends_with("content"));
}

#[tokio::test]
async fn traversal_is_rejected() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        b"GET /files/../secret HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("400 Bad Request"));
}

#[tokio::test]
async fn wrong_token_is_unauthorized() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n",
    )
    .await;
    assert!(response.contains("401 Unauthorized"));
    assert!(
        response.contains("WWW-Authenticate: Basic"),
        "got: {response}"
    );
}

#[tokio::test]
async fn an_unknown_path_is_not_found() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        b"GET /nope HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("404 Not Found"));
}

#[tokio::test]
async fn oversized_headers_are_rejected() {
    let fixture = fixture().await;
    let padding = "a".repeat(MAX_HEADER_BYTES + 1024);
    let raw = format!("GET /health HTTP/1.1\r\nX-Fill: {padding}\r\n\r\n");
    let response = request(fixture.address, raw.as_bytes()).await;
    assert!(response.contains("431 Too Large"), "got: {response}");
}

#[tokio::test]
async fn unsafe_file_names_are_rejected() {
    let fixture = fixture().await;
    for name in [
        ".",
        "..",
        ".hidden",
        "a\0b",
        "C:",
        "C:evil",
        "c:evil",
        "a:b",
        "%43%3Aevil",
    ] {
        let raw = format!(
            "GET /files/{name} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n"
        );
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(
            response.contains("400 Bad Request"),
            "{name} was not rejected: {response}"
        );
    }
    // The POST portal arm applies the same policy before writing.
    for name in ["C:", "C:evil", "a:b"] {
        let raw = format!(
            "POST /files/{name} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: 1\r\n\r\nx"
        );
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(
            response.contains("400 Bad Request"),
            "{name} was not rejected: {response}"
        );
    }
}

/// The buffered-body cap must cover a full-cap *encoded* clipboard
/// files payload: the launcher posts files as base64 JSON, whose body
/// is `ceil(decoded/3)*4` plus envelope bytes. Capping the buffered
/// body at the decoded cap (the old value) 413'd every payload over
/// ~3/4 of the decoded cap before the handler's own checks ran, while
/// the launcher's capture legitimately posts up to the full decoded
/// cap — large binary documents (media-heavy .docx) died there.
#[test]
fn buffered_body_cap_covers_a_full_cap_base64_files_payload() {
    let encoded_full_cap = MAX_CLIPBOARD_FILES_BYTES.div_ceil(3) * 4;
    assert!(
        MAX_BODY_BYTES > encoded_full_cap,
        "cap {MAX_BODY_BYTES} must leave envelope room over the {encoded_full_cap}-byte encoding"
    );
    assert!(
        MAX_BODY_BYTES < encoded_full_cap * 2,
        "cap {MAX_BODY_BYTES} must stay a bounded multiple of the encoded payload"
    );
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let fixture = fixture().await;
    let raw = format!(
        "POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY_BYTES + 1
    );
    let response = request(fixture.address, raw.as_bytes()).await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
}

/// Clipboard basenames keep internal spaces and unicode (real file
/// names have them: `отчёт (1).pdf` copied in the guest must not be
/// refused) but reject edge spaces/dots, separators, Windows-invalid
/// characters and controls.
#[test]
fn clipboard_name_allows_internal_spaces_only() {
    for name in [
        "a.txt",
        "probe spaced file.txt",
        "a b",
        "under_score-dash.dot",
        "отчёт.pdf",
        "файл (1).txt",
        "café 😀.png",
        "a%20b",
        "a+b#c&d.txt",
        ".hidden",
    ] {
        assert!(is_valid_clipboard_name(name), "{name:?} should be valid");
    }
    assert!(is_valid_clipboard_name(&"a".repeat(255)));
    assert!(is_valid_clipboard_name(&"ä".repeat(127)));
    let too_long = "a".repeat(256);
    let too_wide = "ä".repeat(128);
    for name in [
        "",
        ".",
        "..",
        " lead.txt",
        "trail.txt ",
        "trail.",
        "a/b",
        "a\\b",
        "a\0b",
        "a\tb",
        "a:b",
        "a*b",
        "a?b",
        "a\"b",
        "a<b",
        "a>b",
        "a|b",
        too_long.as_str(),
        too_wide.as_str(),
    ] {
        assert!(!is_valid_clipboard_name(name), "{name:?} should be invalid");
    }
}

/// Boundary units of the two string validators: file names from the
/// shared contract policy and the `Authorization` header grammar.
#[test]
fn safe_name_and_bearer_units() {
    let longest = "a".repeat(255);
    let too_long = "a".repeat(256);
    let wide_longest = "ä".repeat(127);
    let wide_too_long = "ä".repeat(128);
    for name in [
        "a",
        "note.txt",
        "ВМ-1",
        longest.as_str(),
        wide_longest.as_str(),
    ] {
        assert!(is_safe_name(name), "{name:?} should be safe");
    }
    for name in [
        "",
        ".",
        "..",
        ".hidden",
        "a/b",
        "a\\b",
        "a\0b",
        "tab\there",
        "newline\nhere",
        too_long.as_str(),
        wide_too_long.as_str(),
    ] {
        assert!(!is_safe_name(name), "{name:?} should be unsafe");
    }

    assert_eq!(
        header_value("Content-Length: 42\r\nHost: x", "content-length"),
        Some("42")
    );
    assert_eq!(header_value("Host: x", "content-length"), None);
    assert_eq!(bearer("Authorization: Bearer secret"), Some("secret"));
    assert_eq!(bearer("authorization: Bearer secret"), Some("secret"));
    assert_eq!(bearer("AUTHORIZATION:Bearer secret"), Some("secret"));
    assert_eq!(
        bearer("Authorization: Bearer secret extra"),
        Some("secret extra")
    );
    assert_eq!(
        bearer("Authorization: Bearer first\r\nAuthorization: Bearer second"),
        Some("first")
    );
    for header in [
        "Authorization: Basic secret",
        "Authorization: bearer secret",
        "Authorization: Bearer",
        "Authorization: Bearer ",
        "X-Authorization: Bearer secret",
        "Host: localhost",
        "",
    ] {
        assert_eq!(bearer(header), None, "{header:?} was accepted");
    }
}

#[test]
fn request_lines_are_validated() {
    assert_eq!(
        parse_request_line("GET /health HTTP/1.1").expect("valid"),
        (String::from("GET"), String::from("/health"))
    );
    assert_eq!(
        parse_request_line("PROPFIND /dav/ HTTP/1.1").expect("valid"),
        (String::from("PROPFIND"), String::from("/dav/"))
    );
    for line in ["", "GET", "GET /health", "GET health HTTP/1.1"] {
        assert!(
            matches!(
                parse_request_line(line),
                Err(BridgeError::InvalidRequest(_))
            ),
            "{line:?} was accepted"
        );
    }
}

/// `Content-Length` is parsed strictly: plain decimal digits only, and
/// repeated headers must agree. A signed value or a conflicting repeat is
/// a framing error, never a number to salvage.
#[test]
fn content_length_is_strict_and_rejects_conflicts() {
    use crate::http::content_length;

    assert_eq!(content_length("Content-Length: 5"), Ok(5));
    assert_eq!(content_length("Host: localhost"), Ok(0));
    assert_eq!(
        content_length("Content-Length: 5\r\nContent-Length: 5"),
        Ok(5),
        "identical repeats are one length"
    );
    for header in [
        "Content-Length: +5",
        "Content-Length: 5, 5",
        "Content-Length: 0x5",
        "Content-Length: -5",
        "Content-Length: ",
        "Content-Length: 5\r\nContent-Length: 6",
    ] {
        assert!(content_length(header).is_err(), "{header:?} was accepted");
    }
}

/// The header search resumes at the already scanned offset and still finds
/// a terminator straddling every previous end (a one-byte drip).
#[test]
fn header_scan_resumes_at_the_scanned_offset() {
    let mut buffer = b"GET / HTTP/1.1\r\nX-Drip: ".to_vec();
    let mut scanned = 0;
    assert_eq!(crate::http::find_headers_from(&buffer, scanned), None);
    scanned = buffer.len().saturating_sub(3);
    for byte in b"\r\n\r\n" {
        buffer.push(*byte);
        if let Some(position) = crate::http::find_headers_from(&buffer, scanned) {
            assert_eq!(position, buffer.len() - 4);
            return;
        }
        scanned = buffer.len().saturating_sub(3);
    }
    panic!("terminator not found");
}

/// A chunked request is refused outright: parsed as Content-Length 0 it
/// would overwrite the PUT target with an empty file (silent data loss)
/// or dispatch an empty POST body.
#[tokio::test]
async fn chunked_requests_are_rejected_instead_of_losing_their_body() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share");
    tokio::fs::write(fixture.share.join("keep.txt"), b"keep")
        .await
        .expect("file");
    let raw = b"PUT /dav/keep.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
                Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    let response = request(fixture.address, raw).await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    assert_eq!(
        tokio::fs::read(fixture.share.join("keep.txt"))
            .await
            .expect("kept file"),
        b"keep",
        "the target must never be truncated by a chunked PUT"
    );
    // A Transfer-Encoding next to a Content-Length is the smuggling shape.
    let raw = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
                Content-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\nhello";
    let response = request(fixture.address, raw).await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
}

/// Conflicting duplicate Content-Length headers are refused, while a single
/// strict value still frames the body normally.
#[tokio::test]
async fn conflicting_content_length_headers_are_rejected() {
    let fixture = fixture().await;
    let raw = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
                Content-Length: 5\r\nContent-Length: 6\r\n\r\nhello!";
    let response = request(fixture.address, raw).await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let raw = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
                Content-Length: 5\r\nContent-Length: 5\r\n\r\nhello";
    let response = request(fixture.address, raw).await;
    assert!(response.contains("204 No Content"), "got: {response}");
}

/// A signed length is not a number: `+5` must not frame a body (it would
/// otherwise be stored as five bytes).
#[tokio::test]
async fn a_signed_content_length_is_not_a_number() {
    let fixture = fixture().await;
    let raw = b"POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\
                Content-Length: +5\r\n\r\nhello";
    let response = request(fixture.address, raw).await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let response = request(
        fixture.address,
        b"GET /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(
        response.ends_with("\r\n\r\n"),
        "nothing must have been stored: {response:?}"
    );
}

#[test]
fn empty_expected_token_authorizes_nothing() {
    // Basic `Og==` decodes to an empty user and password; an empty bearer
    // value is the same non-credential. Neither may match an empty token.
    assert!(!authorized("Authorization: Basic Og==", ""));
    assert!(!authorized("Authorization: Bearer ", ""));
    assert!(!authorized("Authorization: Bearer anything", ""));
}

#[test]
fn http_dates_and_basic_auth_units() {
    assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(http_date(1_700_000_000), "Tue, 14 Nov 2023 22:13:20 GMT");
    assert!(authorized("Authorization: Basic c2VjcmV0Og==", "secret"));
    assert!(authorized("Authorization: Bearer secret", "secret"));
    assert!(!authorized("Authorization: Basic c2VjcmV0Og==", "other"));
    // The constant-time compare must still reject near-misses in both
    // directions (guessed prefix, guessed extension, wrong last byte).
    assert!(!authorized("Authorization: Bearer secre", "secret"));
    assert!(!authorized("Authorization: Bearer secretx", "secret"));
    assert!(!authorized("Authorization: Bearer secr3t", "secret"));
    assert_eq!(base64_decode("YWI=").expect("decode"), b"ab");
    assert_eq!(base64_decode("YWI").expect("decode"), b"ab");
}

#[test]
fn strict_base64_units() {
    assert_eq!(base64_decode_strict("").expect("empty"), b"");
    assert_eq!(base64_decode_strict("YWI=").expect("padded"), b"ab");
    assert_eq!(base64_decode_strict("YQ==").expect("padded"), b"a");
    for bad in ["YWI", "YQ", "Y===", "Y Q==", "YQ==\n", "****", "YWI=\""] {
        assert_eq!(base64_decode_strict(bad), None, "{bad:?} was accepted");
    }
    // Non-canonical trailing bits must be rejected: "AB==" has nonzero
    // discarded bits where "AA==" is the canonical encoding of one zero byte.
    assert_eq!(base64_decode_strict("AB=="), None);
    assert_eq!(base64_decode_strict("AA==").expect("canonical"), b"\0");
}

#[tokio::test]
async fn input_queue_round_trips_unicode_and_drains_once() {
    let fixture = fixture().await;
    // Empty drain first: 200 with no queued lines.
    let response = request_bytes(fixture.address, &http_request("GET", "/input/drain", b"")).await;
    assert!(String::from_utf8_lossy(&response).contains("200 OK"));
    assert!(response_body(&response).is_empty());

    let text = "привет, мир ✓";
    let response = request(
        fixture.address,
        &http_request("POST", "/input/type", text.as_bytes()),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    let response = request_bytes(fixture.address, &http_request("GET", "/input/drain", b"")).await;
    let drained = String::from_utf8_lossy(response_body(&response)).into_owned();
    assert_eq!(drained.trim(), base64_encode(text.as_bytes()));

    // Drained: a second drain is empty.
    let response = request_bytes(fixture.address, &http_request("GET", "/input/drain", b"")).await;
    assert!(response_body(&response).is_empty());

    // Empty and oversize posts are rejected, never queued.
    let response = request(fixture.address, &http_request("POST", "/input/type", b"")).await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let big = vec![b'a'; crate::MAX_INPUT_TEXT_BYTES + 1];
    let response = request(fixture.address, &http_request("POST", "/input/type", &big)).await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
}

#[tokio::test]
async fn staged_paste_waits_for_host_confirmation() {
    let fixture = fixture().await;
    // Nothing pending at first.
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/input/paste-pending", b""),
    )
    .await;
    assert!(response_body(&response).is_empty());

    // The agent stages and holds its request open.
    let address = fixture.address;
    let agent =
        tokio::spawn(
            async move { request(address, &http_request("POST", "/input/paste", b"7")).await },
        );
    wait_for_pending(fixture.address, b"7").await;

    // Exactly one presser may claim the paste: claims carry an opaque
    // per-attempt token (`<seq>:<token>`). A wrong sequence is refused,
    // one token claims (204) while a different token for the same seq is
    // refused (409), the same token retrying stays idempotent (204), and
    // only the claiming token confirming unblocks the agent.
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"9:claim-a"),
    )
    .await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"7:claim-a"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"7:claim-b"),
    )
    .await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"7:claim-a"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // Confirming with the wrong token is refused (409) and an unknown
    // sequence stays refused (404); the claiming token's confirmation
    // unblocks, and its retry is idempotent.
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"7:claim-b"),
    )
    .await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"9:claim-a"),
    )
    .await;
    assert!(response.contains("404 Not Found"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"7:claim-a"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"7:claim-a"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    let response = agent.await.expect("paste request task");
    assert!(response.contains("200 OK"), "got: {response}");
    // After the confirmation the pending slot is no longer empty: it
    // serves the `done:<seq>` completion marker, so a waiter that
    // never saw seq 7 pending (the press+confirm landed between its
    // polls) still learns the paste completed instead of timing out.
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/input/paste-pending", b""),
    )
    .await;
    assert_eq!(response_body(&response), b"done:7");

    // Bad sequences are rejected on both endpoints.
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste", b"nope"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
}

#[tokio::test]
async fn paste_pending_done_marker_lifecycle() {
    let fixture = fixture().await;
    // Helper: the current `GET /input/paste-pending` body.
    async fn pending_body(address: SocketAddr) -> Vec<u8> {
        let response =
            request_bytes(address, &http_request("GET", "/input/paste-pending", b"")).await;
        response_body(&response).to_vec()
    }

    // Nothing staged and nothing completed yet: empty body.
    assert!(pending_body(fixture.address).await.is_empty());

    // Stage + claim + confirm seq 7 (the agent holds its POST open).
    let address = fixture.address;
    let agent =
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
    let response = agent.await.expect("paste request task");
    assert!(response.contains("200 OK"), "got: {response}");

    // The completion marker is served (repeatedly) while idle: this is
    // what lets a CLI waiter that missed the pending window succeed.
    assert_eq!(pending_body(fixture.address).await, b"done:7");
    assert_eq!(pending_body(fixture.address).await, b"done:7");

    // Newly queued typing clears the stale marker, so the queueing
    // waiter's first polls cannot mistake seq 7's completion for its
    // own (its paste has not even been staged yet).
    let response = request(
        fixture.address,
        &http_request("POST", "/input/type", "ещё текст".as_bytes()),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(pending_body(fixture.address).await.is_empty());

    // A fresh staging supersedes the marker too: pending wins over any
    // previous completion, and completing the new paste replaces the
    // marker with the new sequence.
    let address = fixture.address;
    let agent =
        tokio::spawn(
            async move { request(address, &http_request("POST", "/input/paste", b"8")).await },
        );
    wait_for_pending(fixture.address, b"8").await;
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-claim", b"8:presser-b"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request(
        fixture.address,
        &http_request("POST", "/input/paste-done", b"8:presser-b"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = agent.await.expect("paste request task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert_eq!(pending_body(fixture.address).await, b"done:8");
}

#[tokio::test]
async fn active_window_report_round_trips() {
    let fixture = fixture().await;
    let response = request(fixture.address, &http_request("GET", "/active-window", b"")).await;
    assert!(response.contains("404 Not Found"), "got: {response}");

    let report = br#"{"app":"TextEdit","x":10,"y":20,"w":800,"h":600}"#;
    let response = request(
        fixture.address,
        &http_request("POST", "/active-window", report),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response =
        request_bytes(fixture.address, &http_request("GET", "/active-window", b"")).await;
    assert_eq!(response_body(&response), report);

    // Non-JSON and oversize reports are rejected, keeping the last good one.
    let response = request(
        fixture.address,
        &http_request("POST", "/active-window", b"hello"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    let big = vec![b'x'; crate::MAX_ACTIVE_WINDOW_BYTES + 1];
    let response = request(
        fixture.address,
        &http_request("POST", "/active-window", &big),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
    let response =
        request_bytes(fixture.address, &http_request("GET", "/active-window", b"")).await;
    assert_eq!(response_body(&response), report);
}

#[tokio::test]
async fn files_portal_percent_decodes_spaced_names() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        &http_request(
            "POST",
            "/files/clip-9-my%20spaced%20file.txt",
            b"portal bytes",
        ),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert_eq!(
        tokio::fs::read(fixture.share.join("clip-9-my spaced file.txt"))
            .await
            .expect("written"),
        b"portal bytes"
    );
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/files/clip-9-my%20spaced%20file.txt", b""),
    )
    .await;
    assert_eq!(response_body(&response), b"portal bytes");

    // An encoded traversal still fails the safe-name policy after decoding.
    let response = request(
        fixture.address,
        &http_request("POST", "/files/%2e%2e%2fsecret", b"x"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
}

/// One portal POST, optionally stamped with an upload-batch id header.
fn portal_post(path: &str, body: &[u8], upload_id: Option<u64>) -> Vec<u8> {
    let stamp = upload_id.map_or_else(String::new, |id| format!("X-Reims-Upload-Id: {id}\r\n"));
    let mut raw = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n{stamp}\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

#[tokio::test]
async fn portal_uploads_are_isolated_per_batch_under_original_names() {
    let fixture = fixture().await;
    // A spaced Cyrillic original name, no stamped prefix anywhere.
    let name = "отчёт (1).pdf";
    let encoded = crate::percent_encode_segment(name);
    let staging = fixture.share.join(".portal-uploads");

    // Batch 41 uploads + registers: the payload advertises the
    // original name, downloads by id, and the staging dir is gone.
    let response = request(
        fixture.address,
        &portal_post(&format!("/files/{encoded}"), b"unicode-one", Some(41)),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(
        !fixture.share.join(name).exists(),
        "isolated staging, never the flat share root"
    );
    assert!(
        staging.join("41").join(name).exists(),
        "staged under the upload id"
    );
    let response = request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard/from-files",
            format!("id=41\nname={name}\n").as_bytes(),
        ),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert_eq!(response_body(response.as_bytes()), b"1");
    assert!(
        !staging.join("41").exists(),
        "staging cleaned at registration"
    );

    // Batch 42 uploads the same original name but has not registered:
    // payload 1 still downloads its own bytes by id, untouched.
    let response = request(
        fixture.address,
        &portal_post(&format!("/files/{encoded}"), b"unicode-two", Some(42)),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let response = request_bytes(
        fixture.address,
        &http_request("GET", &format!("/clipboard/bytes/1/{encoded}"), b""),
    )
    .await;
    assert_eq!(
        response_body(&response),
        b"unicode-one",
        "the second batch's portal upload must not clobber payload 1"
    );

    // Batch 42 registers: payload 2 carries the new bytes under the
    // same original name; the flat share root stays clean throughout.
    let response = request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard/from-files",
            format!("id=42\nname={name}\n").as_bytes(),
        ),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert_eq!(response_body(response.as_bytes()), b"2");
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(
        response.ends_with(&format!(
            "kind=files\nid=2\nmethod=copy\nname={name}\nsize=11\n"
        )),
        "got: {response}"
    );
    let response = request_bytes(
        fixture.address,
        &http_request("GET", &format!("/clipboard/bytes/2/{encoded}"), b""),
    )
    .await;
    assert_eq!(response_body(&response), b"unicode-two");
    assert!(!fixture.share.join(name).exists());
    assert!(!staging.join("42").exists(), "staging cleaned again");
}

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
