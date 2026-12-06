use crate::BridgeConfig;
use crate::BridgeError;
use crate::MAX_BODY_BYTES;
use crate::MAX_HEADER_BYTES;
use crate::http::{authorized, base64_decode, bearer, header_value, http_date, parse_request_line};
use crate::serve_on;
use reims_core::contracts::is_safe_name;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::net::TcpListener;
use tokio::net::TcpStream;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Fixture {
    _directory: tempfile::TempDir,
    address: SocketAddr,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    share: PathBuf,
}

async fn fixture() -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let config = BridgeConfig::new(0, "secret", share.clone());
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _directory: directory,
        address,
        server,
        share,
    }
}

async fn request(address: SocketAddr, raw: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream.write_all(raw).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    String::from_utf8_lossy(&response).into_owned()
}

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
    fixture.server.abort();
}

#[tokio::test]
async fn bootstrap_script_is_public() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join("install.sh"), b"echo bootstrap")
        .await
        .expect("write script");
    let response = request(
        fixture.address,
        b"GET /bootstrap HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"));
    assert!(response.ends_with("echo bootstrap"));
    fixture.server.abort();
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
    fixture.server.abort();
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
    fixture.server.abort();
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

    let report = b"en0=10.0.2.15\ngateway=10.0.2.2\n";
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
        response.ends_with("en0=10.0.2.15\ngateway=10.0.2.2\n"),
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
    fixture.server.abort();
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
    fixture.server.abort();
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
    fixture.server.abort();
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
    fixture.server.abort();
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
    fixture.server.abort();
}

#[tokio::test]
async fn oversized_headers_are_rejected() {
    let fixture = fixture().await;
    let padding = "a".repeat(MAX_HEADER_BYTES + 1024);
    let raw = format!("GET /health HTTP/1.1\r\nX-Fill: {padding}\r\n\r\n");
    let response = request(fixture.address, raw.as_bytes()).await;
    assert!(response.contains("431 Too Large"), "got: {response}");
    fixture.server.abort();
}

#[tokio::test]
async fn unsafe_file_names_are_rejected() {
    let fixture = fixture().await;
    for name in [".", "..", ".hidden", "a\0b"] {
        let raw = format!(
            "GET /files/{name} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n"
        );
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(
            response.contains("400 Bad Request"),
            "{name} was not rejected: {response}"
        );
    }
    fixture.server.abort();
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
    fixture.server.abort();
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

#[tokio::test]
async fn dav_propfind_lists_the_share_root() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(fixture.share.join("docs"))
        .await
        .expect("docs dir");
    tokio::fs::write(fixture.share.join("docs/note.txt"), b"hello dav")
        .await
        .expect("note");
    let response = request(
        fixture.address,
        b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 1\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert!(response.contains("207 Multi-Status"), "got: {response}");
    assert!(response.contains("/dav/docs/"), "got: {response}");
    assert!(response.contains("<D:collection/>"), "got: {response}");

    let response = request(
        fixture.address,
        b"PROPFIND /dav/docs/note.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 0\r\n\r\n",
    )
    .await;
    assert!(
        response.contains("<D:getcontentlength>9</D:getcontentlength>"),
        "got: {response}"
    );
    assert!(response.contains("GMT"), "got: {response}");
    fixture.server.abort();
}

#[tokio::test]
async fn dav_put_get_delete_round_trips_with_basic_auth() {
    let fixture = fixture().await;
    // base64("secret:") == "c2VjcmV0Og=="; the guest WebDAV client sends
    // the bridge token as the Basic username.
    let put = b"PUT /dav/incoming/hello.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic c2VjcmV0Og==\r\nContent-Length: 5\r\n\r\nworld";
    let response = request(fixture.address, put).await;
    assert!(response.contains("201 Created"), "got: {response}");
    assert_eq!(
        tokio::fs::read(fixture.share.join("incoming/hello.txt"))
            .await
            .expect("uploaded"),
        b"world"
    );

    let response = request(
        fixture.address,
        b"GET /dav/incoming/hello.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.ends_with("world"), "got: {response}");

    let response = request(
        fixture.address,
        b"DELETE /dav/incoming/hello.txt HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(!fixture.share.join("incoming/hello.txt").exists());
    fixture.server.abort();
}

#[tokio::test]
async fn dav_requires_auth_and_rejects_traversal() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");

    let response = request(
        fixture.address,
        b"GET /dav/../secret HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");

    let response = request(
        fixture.address,
        b"GET /dav/%2e%2e/secret HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");

    let response = request(
        fixture.address,
        b"OPTIONS /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains("DAV: 1, 2"), "got: {response}");
    fixture.server.abort();
}

#[test]
fn http_dates_and_basic_auth_units() {
    assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(http_date(1_700_000_000), "Tue, 14 Nov 2023 22:13:20 GMT");
    assert!(authorized("Authorization: Basic c2VjcmV0Og==", "secret"));
    assert!(authorized("Authorization: Bearer secret", "secret"));
    assert!(!authorized("Authorization: Basic c2VjcmV0Og==", "other"));
    assert_eq!(base64_decode("YWI=").expect("decode"), b"ab");
    assert_eq!(base64_decode("YWI").expect("decode"), b"ab");
}
