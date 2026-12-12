use crate::BridgeConfig;
use crate::BridgeError;
use crate::MAX_BODY_BYTES;
use crate::MAX_CLIPBOARD_FILES_BYTES;
use crate::MAX_CLIPBOARD_IMAGE_BYTES;
use crate::MAX_CLIPBOARD_TEXT_BYTES;
use crate::MAX_HEADER_BYTES;
use crate::SharedFolderMount;
use crate::http::{
    authorized, base64_decode, base64_decode_strict, base64_encode, bearer, header_value,
    http_date, parse_request_line,
};
use crate::is_valid_clipboard_name;
use crate::serve_on;
use reims_core::contracts::is_safe_name;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::net::TcpListener;
use tokio::net::TcpStream;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) struct Fixture {
    pub(crate) _directory: tempfile::TempDir,
    pub(crate) address: SocketAddr,
    pub(crate) server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    pub(crate) share: PathBuf,
    pub(crate) extra: PathBuf,
    pub(crate) readonly: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

pub(crate) async fn fixture() -> Fixture {
    fixture_inner(false).await
}

/// A fixture whose config adds a writable `extra` folder and a read-only
/// `readonly` folder next to the default share for `/davf/...` tests.
async fn fixture_with_folders() -> Fixture {
    fixture_inner(true).await
}

/// A fixture serving one explicit clipboard policy; the returned handle
/// is the same `Arc` the running bridge reads, for live retunes.
async fn fixture_with_policy(
    policy: reims_core::contracts::ClipboardPolicy,
) -> (
    Fixture,
    std::sync::Arc<std::sync::RwLock<reims_core::contracts::ClipboardPolicy>>,
) {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let config = BridgeConfig::new(0, "secret", share.clone()).with_clipboard_policy(policy);
    let handle = config.clipboard_policy_handle();
    let server = tokio::spawn(serve_on(listener, config));
    (
        Fixture {
            _directory: directory,
            address,
            server,
            share,
            extra: PathBuf::from("unused"),
            readonly: PathBuf::from("unused"),
        },
        handle,
    )
}

async fn fixture_inner(extra_folders: bool) -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let extra = if extra_folders {
        directory.path().join("extra")
    } else {
        directory.path().join("unused")
    };
    let readonly = if extra_folders {
        directory.path().join("readonly")
    } else {
        extra.clone()
    };
    if extra_folders {
        tokio::fs::create_dir_all(&readonly)
            .await
            .expect("readonly dir");
        tokio::fs::write(readonly.join("kept.txt"), b"kept")
            .await
            .expect("kept file");
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let mut config = BridgeConfig::new(0, "secret", share.clone());
    if extra_folders {
        config = config
            .with_folder(SharedFolderMount {
                id: String::from("extra"),
                dir: extra.clone(),
                writable: true,
            })
            .with_folder(SharedFolderMount {
                id: String::from("readonly"),
                dir: readonly.clone(),
                writable: false,
            });
    }
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _directory: directory,
        address,
        server,
        share,
        extra,
        readonly,
    }
}

pub(crate) async fn request(address: SocketAddr, raw: &[u8]) -> String {
    String::from_utf8_lossy(&request_bytes(address, raw).await).into_owned()
}

async fn request_bytes(address: SocketAddr, raw: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream.write_all(raw).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    response
}

/// Builds one authenticated request with a binary-safe body.
pub(crate) fn http_request(method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

/// The body of a raw HTTP response (everything after the header separator).
pub(crate) fn response_body(response: &[u8]) -> &[u8] {
    response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(response, |position| &response[position + 4..])
}

/// A payload with a valid PNG signature and a distinctive tail.
fn sample_png() -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(b"samplepng");
    png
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

#[test]
fn percent_encode_segment_escapes_spaces_and_keeps_unreserved() {
    assert_eq!(
        crate::percent_encode_segment("clip-2-guest spaced.txt"),
        "clip-2-guest%20spaced.txt"
    );
    assert_eq!(crate::percent_encode_segment("a+b/c"), "a%2Bb%2Fc");
    assert_eq!(crate::percent_encode_segment("plain-._~"), "plain-._~");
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
    assert!(response.contains("DAV: 1\r\n"), "got: {response}");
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
async fn longpoll_answers_immediately_when_id_differs_and_since_is_zero() {
    let fixture = fixture().await;
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    // since=0 answers at once on a SET slot (every set id is ≥ 1, so
    // the `!=` comparison delivers it), with the policy header stamped.
    // The never-set slot is the exception: it waits instead (see
    // `longpoll_on_never_set_slot_waits_then_304`).
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=0&wait=5", b""),
    )
    .await;
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "set-slot since=0 answered at once: {:?}",
        started.elapsed()
    );
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(
        response.contains("X-Clip-Policy: enabled=1;dir=bidirectional;text=1;files=1;images=1"),
        "got: {response}"
    );
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
    // Any id unequal to the current SET slot's id also answers
    // immediately — including a stale `since` above it left over from
    // before a bridge restart — on the JSON form as well.
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json?since=99&wait=5", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains(r#""id":1"#), "got: {response}");
    // The no-query legacy forms stay immediate reads.
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
}

#[tokio::test]
async fn longpoll_timeout_answers_304_with_policy_header() {
    let fixture = fixture().await;
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    let started = std::time::Instant::now();
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=1&wait=1", b""),
    )
    .await;
    assert!(
        String::from_utf8_lossy(&response).contains("304 Not Modified"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(response_body(&response).is_empty(), "304 carries no body");
    assert!(
        String::from_utf8_lossy(&response).contains("X-Clip-Policy: enabled=1;"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "the wait actually waited: {:?}",
        started.elapsed()
    );
    // wait=0 never waits.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json?since=1&wait=0", b""),
    )
    .await;
    assert!(response.contains("304 Not Modified"), "got: {response}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "wait=0 answered at once: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn longpoll_wakes_when_another_task_posts() {
    let fixture = fixture().await;
    assert!(
        request(fixture.address, &http_request("POST", "/clipboard", b"one"),)
            .await
            .contains("204 No Content")
    );
    let address = fixture.address;
    let waiter = tokio::spawn(async move {
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=1&wait=5", b""),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        request(fixture.address, &http_request("POST", "/clipboard", b"two"),)
            .await
            .contains("204 No Content")
    );
    let response = waiter.await.expect("longpoll task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("kind=text\nid=2\n"), "got: {response:?}");
}

#[test]
fn never_set_slot_is_only_the_initial_id_zero_text() {
    // The longpoll "unchanged" rule keys on this predicate: id 0 with
    // empty text exists only before the first post in an incarnation.
    // A deliberately posted empty text gets id ≥ 1 and is a real
    // payload (a host-side clear), never the never-set slot.
    let mut state = crate::ClipboardState::default();
    assert!(state.payload().is_initial_empty());
    assert_eq!(state.set_text(String::new()), 1);
    assert!(!state.payload().is_initial_empty());
}

#[tokio::test]
async fn longpoll_on_never_set_slot_waits_then_304() {
    // S8c regression: `since=0&wait=1` on the empty initial slot used
    // to answer 200 (kind=text id=0) instantly, so the guest agent
    // spun at full speed applying/acking nothing. It must now wait
    // like an unchanged id and answer 304 at the deadline.
    let fixture = fixture().await;
    let started = std::time::Instant::now();
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=0&wait=1", b""),
    )
    .await;
    assert!(
        String::from_utf8_lossy(&response).contains("304 Not Modified"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(response_body(&response).is_empty(), "304 carries no body");
    assert!(
        String::from_utf8_lossy(&response).contains("X-Clip-Policy: enabled=1;"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "the wait actually waited: {:?}",
        started.elapsed()
    );
    // A stale pre-restart `since` above the current id (0) on the
    // still never-set slot waits the same way instead of taking the
    // old `!=` immediate path — on the JSON form too.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json?since=5&wait=1", b""),
    )
    .await;
    assert!(response.contains("304 Not Modified"), "got: {response}");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "stale-since wait actually waited: {:?}",
        started.elapsed()
    );
    // wait=0 never waits, but still answers 304 (not the empty 200)
    // for the never-set slot.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=0&wait=0", b""),
    )
    .await;
    assert!(response.contains("304 Not Modified"), "got: {response}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "wait=0 answered at once: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn longpoll_on_never_set_slot_wakes_on_first_post() {
    let fixture = fixture().await;
    let address = fixture.address;
    let waiter = tokio::spawn(async move {
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=0&wait=5", b""),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !waiter.is_finished(),
        "never-set slot must hold the longpoll open, not answer at once"
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    let response = waiter.await.expect("longpoll task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
    // The slot is set now: a stale `since` above the current id (the
    // pre-restart shapes) answers immediately via `!=`, no wait.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=99&wait=5", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "set-slot stale since answered at once: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn longpoll_stale_since_colliding_with_first_post_still_delivers() {
    // Bridge-restart corner: the poller carries `since=1` from the
    // previous incarnation, the slot reset to the never-set id 0, and
    // the first post in this incarnation is assigned id 1 again. The
    // id comparison alone would read "unchanged" forever; the watch
    // firing during the wait is what makes this waiter deliver.
    let fixture = fixture().await;
    let address = fixture.address;
    let waiter = tokio::spawn(async move {
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=1&wait=5", b""),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !waiter.is_finished(),
        "stale since on the never-set slot must wait for the first post"
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    let response = waiter.await.expect("longpoll task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
}

#[tokio::test]
async fn longpoll_rejects_bad_since_and_wait() {
    let fixture = fixture().await;
    for path in [
        "/clipboard/meta?since=abc&wait=1",
        "/clipboard/meta?since=1&wait=-1",
        "/clipboard.json?since=1&wait=abc",
        "/clipboard.json?since=1.5&wait=1",
    ] {
        let response = request(fixture.address, &http_request("GET", path, b"")).await;
        assert!(
            response.contains("400 Bad Request"),
            "{path}: got: {response}"
        );
    }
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
async fn longpoll_waking_into_a_disabled_policy_answers_503() {
    use reims_core::contracts::ClipboardPolicy;
    let (fixture, handle) = fixture_with_policy(ClipboardPolicy::default()).await;
    assert!(
        request(fixture.address, &http_request("POST", "/clipboard", b"one"),)
            .await
            .contains("204 No Content")
    );
    let address = fixture.address;
    let waiter = tokio::spawn(async move {
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=1&wait=5", b""),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    *handle.write().expect("policy lock") = ClipboardPolicy {
        enabled: false,
        ..ClipboardPolicy::default()
    };
    let response = waiter.await.expect("longpoll task");
    assert!(
        response.contains("503 Service Unavailable"),
        "got: {response}"
    );
    assert!(response.contains("Retry-After: 5"), "got: {response}");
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
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/input/paste-pending", b""),
    )
    .await;
    assert_eq!(response_body(&response), b"7");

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
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(pending_body(fixture.address).await, b"7");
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
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(pending_body(fixture.address).await, b"8");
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
        response.ends_with("kind=files\nid=1\nname=a.txt\nsize=10\nname=b.txt\nsize=6\n"),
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
        response.ends_with("kind=files\nid=3\nname=a spaced file.txt\nsize=6\n"),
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
        response.ends_with(&format!("kind=files\nid=4\nname={portal_name}\nsize=7\n")),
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
        response.ends_with(&format!("kind=files\nid=2\nname={name}\nsize=11\n")),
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

#[tokio::test]
async fn dav_named_folder_round_trips_with_prefixed_hrefs() {
    let fixture = fixture_with_folders().await;
    let put = http_request("PUT", "/davf/extra/incoming/hello.txt", b"world");
    let response = request(fixture.address, &put).await;
    assert!(response.contains("201 Created"), "got: {response}");
    assert_eq!(
        tokio::fs::read(fixture.extra.join("incoming/hello.txt"))
            .await
            .expect("uploaded"),
        b"world"
    );

    let response = request(
        fixture.address,
        &http_request("GET", "/davf/extra/incoming/hello.txt", b""),
    )
    .await;
    assert!(response.ends_with("world"), "got: {response}");

    let response = request(
        fixture.address,
        &http_request("PROPFIND", "/davf/extra/incoming/", b""),
    )
    .await;
    assert!(response.contains("207 Multi-Status"), "got: {response}");
    assert!(
        response.contains("/davf/extra/incoming/hello.txt"),
        "got: {response}"
    );

    let response = request(
        fixture.address,
        &http_request("DELETE", "/davf/extra/incoming/hello.txt", b""),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(!fixture.extra.join("incoming/hello.txt").exists());

    // Legacy /dav is unaffected and keeps its own hrefs.
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join("legacy.txt"), b"legacy")
        .await
        .expect("legacy file");
    let response = request(
        fixture.address,
        &http_request("GET", "/dav/legacy.txt", b""),
    )
    .await;
    assert!(response.ends_with("legacy"), "got: {response}");
    let response = request(fixture.address, &http_request("PROPFIND", "/dav/", b"")).await;
    assert!(response.contains("/dav/legacy.txt"), "got: {response}");
    assert!(!response.contains("/davf/"), "unexpected: {response}");
}

#[tokio::test]
async fn dav_readonly_folder_rejects_writes_and_unknown_folder_is_404() {
    let fixture = fixture_with_folders().await;
    for (method, path, body) in [
        ("PUT", "/davf/readonly/new.txt", &b"data"[..]),
        ("DELETE", "/davf/readonly/kept.txt", &b""[..]),
        ("MKCOL", "/davf/readonly/subdir", &b""[..]),
    ] {
        let response = request(fixture.address, &http_request(method, path, body)).await;
        assert!(
            response.contains("403 Forbidden"),
            "{method} {path}: got: {response}"
        );
    }
    assert!(fixture.readonly.join("kept.txt").exists());
    assert!(!fixture.readonly.join("new.txt").exists());
    assert!(!fixture.readonly.join("subdir").exists());

    // Reading a read-only folder still works.
    let response = request(
        fixture.address,
        &http_request("GET", "/davf/readonly/kept.txt", b""),
    )
    .await;
    assert!(response.ends_with("kept"), "got: {response}");

    for (method, path) in [
        ("PROPFIND", "/davf/nope/"),
        ("GET", "/davf/nope/kept.txt"),
        ("PUT", "/davf/nope/new.txt"),
        ("DELETE", "/davf/nope/kept.txt"),
    ] {
        let response = request(fixture.address, &http_request(method, path, b"data")).await;
        assert!(
            response.contains("404 Not Found"),
            "{method} {path}: got: {response}"
        );
    }
}

#[test]
fn with_folder_ignores_invalid_and_duplicate_ids() {
    let config = BridgeConfig::new(0, "secret", PathBuf::from("share"))
        .with_folder(SharedFolderMount {
            id: String::from("bad/name"),
            dir: PathBuf::from("bad"),
            writable: true,
        })
        .with_folder(SharedFolderMount {
            id: String::from("share"),
            dir: PathBuf::from("replacement"),
            writable: false,
        })
        .with_folder(SharedFolderMount {
            id: String::from("extra"),
            dir: PathBuf::from("extra"),
            writable: true,
        })
        .with_folder(SharedFolderMount {
            id: String::from("extra"),
            dir: PathBuf::from("extra-again"),
            writable: false,
        });
    assert_eq!(config.folders.len(), 2);
    assert_eq!(config.folders[0].id, "share");
    assert_eq!(config.folders[0].dir, PathBuf::from("share"));
    assert!(config.folders[0].writable);
    assert_eq!(config.folders[1].id, "extra");
    assert_eq!(config.folders[1].dir, PathBuf::from("extra"));
}

/// One authenticated request with extra headers and a body.
fn http_request_extra(method: &str, path: &str, extra_headers: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n{extra_headers}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

const LOCK_BODY: &[u8] = b"<?xml version=\"1.0\"?><D:lockinfo xmlns:D=\"DAV\">\
    <D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype>\
    <D:owner><D:href>http://example.test/owner</D:href></D:owner></D:lockinfo>";

#[tokio::test]
async fn dav_lock_blocks_others_and_unlock_releases() {
    let fixture = fixture().await;
    // OPTIONS advertises DAV class 1 with LOCK in Allow (the lock subset).
    let response = request(
        fixture.address,
        &http_request_extra("OPTIONS", "/dav/", "", b""),
    )
    .await;
    assert!(response.contains("DAV: 1\r\n"), "got: {response}");
    assert!(response.contains("LOCK"), "got: {response}");

    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/lockme.txt", b"data"),
    )
    .await;
    assert!(response.contains("201 Created"), "got: {response}");

    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/lockme.txt", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let start = text
        .find("opaquelocktoken:")
        .expect("lock token in response");
    let token: String = text[start..]
        .chars()
        .take_while(|c| !matches!(c, '<' | '>' | '"' | ' '))
        .collect();
    assert!(!token.is_empty());

    // A second LOCK without the token is refused.
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/lockme.txt", "", LOCK_BODY),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");

    // PUT without the token is refused; with the token in If it lands.
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/lockme.txt", b"evil"),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
    let if_header = format!("If: (<{token}>)\r\n");
    let response = request(
        fixture.address,
        &http_request_extra("PUT", "/dav/lockme.txt", &if_header, b"mine"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // UNLOCK with a wrong token fails; with the right one it releases.
    let wrong = request(
        fixture.address,
        &http_request_extra(
            "UNLOCK",
            "/dav/lockme.txt",
            "Lock-Token: <opaquelocktoken:wrong>\r\n",
            b"",
        ),
    )
    .await;
    assert!(wrong.contains("403 Forbidden"), "got: {wrong}");
    let unlock_header = format!("Lock-Token: <{token}>\r\n");
    let response = request(
        fixture.address,
        &http_request_extra("UNLOCK", "/dav/lockme.txt", &unlock_header, b""),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // After unlocking, an untokened PUT works again.
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/lockme.txt", b"free"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // LOCK on a missing file creates a lock-null resource.
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/fresh.txt", "", LOCK_BODY),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(fixture.share.join("fresh.txt").is_file());
}

#[tokio::test]
async fn dav_manifest_lists_files_with_sizes_and_mtimes() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(fixture.share.join("sub"))
        .await
        .expect("subdir");
    tokio::fs::write(fixture.share.join("top.txt"), b"hello")
        .await
        .expect("top");
    tokio::fs::write(fixture.share.join("sub/deep.txt"), b"deep-content")
        .await
        .expect("deep");

    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/dav-manifest/share", b""),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let body = String::from_utf8_lossy(response_body(&response)).into_owned();
    let mut seen: Vec<(String, String, String)> = Vec::new();
    for line in body.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 3, "line: {line}");
        let rel = crate::http::base64_decode(parts[0]).expect("base64 rel");
        seen.push((
            String::from_utf8_lossy(&rel).into_owned(),
            parts[1].to_string(),
            parts[2].to_string(),
        ));
    }
    seen.sort();
    assert_eq!(seen.len(), 2, "body: {body}");
    assert_eq!(seen[0].0, "sub/deep.txt");
    assert_eq!(seen[0].1, "12");
    assert_eq!(seen[1].0, "top.txt");
    assert_eq!(seen[1].1, "5");
    for (_, _, mtime) in &seen {
        assert!(mtime.parse::<u64>().is_ok_and(|value| value > 0));
    }

    let response = request(
        fixture.address,
        &http_request("GET", "/dav-manifest/nope", b""),
    )
    .await;
    assert!(response.contains("404 Not Found"), "got: {response}");
}

/// Extracts the `opaquelocktoken:…` token from a LOCK response (the token
/// travels in the response body; the same parsing the lock test above uses).
fn lock_token_from_response(response: &str) -> String {
    let start = response
        .find("opaquelocktoken:")
        .expect("lock token in response");
    let token: String = response[start..]
        .chars()
        .take_while(|c| !matches!(c, '<' | '>' | '"' | ' ' | '\r' | '\n'))
        .collect();
    assert!(!token.is_empty(), "empty lock token in: {response}");
    token
}

#[tokio::test]
async fn dav_concurrent_locks_exactly_one_wins() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/contended.txt", b"data"),
    )
    .await;
    assert!(response.contains("201 Created"), "got: {response}");

    // Two LOCKs for the same path fired concurrently: the server reserves
    // the lock under one guard before touching the resource, so exactly
    // one request wins (200) and the other is refused (423).
    let raw = http_request_extra("LOCK", "/dav/contended.txt", "", LOCK_BODY);
    let address = fixture.address;
    let (first, second) = tokio::join!(request(address, &raw), request(address, &raw));
    let wins = [&first, &second]
        .iter()
        .filter(|response| response.contains("200 OK"))
        .count();
    let refused = [&first, &second]
        .iter()
        .filter(|response| response.contains("423 Locked"))
        .count();
    assert_eq!(
        (wins, refused),
        (1, 1),
        "expected exactly one 200 and one 423, got wins={wins} refused={refused}:\n{first}\n---\n{second}"
    );
}

#[tokio::test]
async fn dav_ancestor_lock_covers_children_and_options_advertises_dav1() {
    let fixture = fixture().await;

    // OPTIONS advertises DAV class 1 only (LOCK/UNLOCK are a deliberate
    // subset; class 2 would promise COPY/MOVE).
    let response = request(
        fixture.address,
        &http_request_extra("OPTIONS", "/dav/", "", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains("DAV: 1\r\n"), "got: {response}");
    assert!(!response.contains("DAV: 1, 2"), "got: {response}");
    assert!(response.contains("LOCK"), "got: {response}");

    tokio::fs::create_dir_all(fixture.share.join("lockeddir"))
        .await
        .expect("locked dir");

    // Lock the directory itself (depth-infinity semantics).
    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/lockeddir", "Depth: infinity\r\n", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let token = lock_token_from_response(&text);

    // A child PUT without the token is refused by the ancestor lock, and
    // nothing is written.
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/lockeddir/child.txt", b"evil"),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
    assert!(!fixture.share.join("lockeddir/child.txt").exists());

    // The same PUT presenting the ancestor lock's token lands.
    let lock_token_header = format!("Lock-Token: <{token}>\r\n");
    let response = request(
        fixture.address,
        &http_request_extra(
            "PUT",
            "/dav/lockeddir/child.txt",
            &lock_token_header,
            b"mine",
        ),
    )
    .await;
    assert!(response.contains("201 Created"), "got: {response}");
    assert_eq!(
        tokio::fs::read(fixture.share.join("lockeddir/child.txt"))
            .await
            .expect("child written"),
        b"mine"
    );
}

#[tokio::test]
async fn dav_overlapping_locks_are_rejected_in_both_directions() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(fixture.share.join("a"))
        .await
        .expect("dir a");
    tokio::fs::create_dir_all(fixture.share.join("c"))
        .await
        .expect("dir c");

    // Child first, then the parent: the parent LOCK must be refused
    // (423) — overlapping locks cannot coexist, so the ancestor token
    // can never shadow (or be shadowed by) the child's.
    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/a/b.txt", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let child_token = lock_token_from_response(&text);
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/a", "", LOCK_BODY),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");

    // A PUT under the deepest (child) lock presenting its token works.
    let lock_token_header = format!("Lock-Token: <{child_token}>\r\n");
    let response = request(
        fixture.address,
        &http_request_extra("PUT", "/dav/a/b.txt", &lock_token_header, b"mine"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // Parent first, then the child: the existing ancestor check refuses
    // the child LOCK the same way.
    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/c", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/c/d.txt", "", LOCK_BODY),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
}

#[tokio::test]
async fn dav_dot_segment_shares_the_files_lock() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/lockme.txt", b"data"),
    )
    .await;
    assert!(response.contains("201 Created"), "got: {response}");

    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/lockme.txt", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let token = lock_token_from_response(&text);

    // The `.` segment resolves to the same file, so it must meet the
    // same lock: no token -> 423 and nothing written; with it -> 204.
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/./lockme.txt", b"evil"),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
    assert_eq!(
        tokio::fs::read(fixture.share.join("lockme.txt"))
            .await
            .expect("locked file"),
        b"data"
    );
    let lock_token_header = format!("Lock-Token: <{token}>\r\n");
    let response = request(
        fixture.address,
        &http_request_extra("PUT", "/dav/./lockme.txt", &lock_token_header, b"mine"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // And a second LOCK addressed through the dot form sees the same lock.
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/./lockme.txt", "", LOCK_BODY),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
}

#[cfg(windows)]
#[tokio::test]
async fn dav_case_variant_shares_the_lock_on_windows() {
    let fixture = fixture().await;
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/CaseLock.txt", b"data"),
    )
    .await;
    assert!(response.contains("201 Created"), "got: {response}");
    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/CaseLock.txt", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let token = lock_token_from_response(&text);

    // NTFS is case-insensitive: the lowercase spelling is the same file
    // and must present the same token.
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/caselock.txt", b"evil"),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
    let lock_token_header = format!("Lock-Token: <{token}>\r\n");
    let response = request(
        fixture.address,
        &http_request_extra("PUT", "/dav/CASELOCK.TXT", &lock_token_header, b"mine"),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
}

#[tokio::test]
async fn dav_delete_of_a_locked_parent_requires_the_child_token() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(fixture.share.join("a"))
        .await
        .expect("dir a");

    // Lock the child (lock-null creates it) and remember its token.
    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/a/b.txt", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let token = lock_token_from_response(&text);
    let lock_token_header = format!("Lock-Token: <{token}>\r\n");

    // Deleting the locked file itself without the token: refused.
    let response = request(
        fixture.address,
        &http_request("DELETE", "/dav/a/b.txt", b""),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");
    assert!(fixture.share.join("a/b.txt").exists());

    // Deleting the parent recursively without the child token: refused,
    // and the whole subtree survives.
    let response = request(fixture.address, &http_request("DELETE", "/dav/a", b"")).await;
    assert!(response.contains("423 Locked"), "got: {response}");
    assert!(fixture.share.join("a/b.txt").exists());

    // Presenting the child token satisfies the one descendant lock, so
    // the recursive delete proceeds.
    let response = request(
        fixture.address,
        &http_request_extra("DELETE", "/dav/a", &lock_token_header, b""),
    )
    .await;
    assert!(response.contains("204 No Content"), "got: {response}");
    assert!(!fixture.share.join("a").exists());
}

#[tokio::test]
async fn dav_ancestor_holder_cannot_mint_an_overlapping_child_lock() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(fixture.share.join("c"))
        .await
        .expect("dir c");

    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/c", "", LOCK_BODY),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    let token = lock_token_from_response(&text);
    let lock_token_header = format!("Lock-Token: <{token}>\r\n");

    // Even presenting the ancestor token, minting a descendant lock is
    // refused: overlapping locks never coexist.
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/c/d.txt", &lock_token_header, LOCK_BODY),
    )
    .await;
    assert!(response.contains("423 Locked"), "got: {response}");

    // Refreshing the ancestor lock itself with its token still works
    // (empty body = refresh under this bridge's lock subset).
    let response = request(
        fixture.address,
        &http_request_extra("LOCK", "/dav/c", &lock_token_header, b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
}
