//! WebDAV tests: PROPFIND/PUT/GET/DELETE, auth and traversal, named
//! and read-only folders, manifests and exclusive locks. Split out of
//! `tests.rs` to keep every file reviewable.

use super::fixture::{
    fixture, fixture_with_folders, http_request, http_request_extra, request, request_bytes,
    response_body,
};
use crate::BridgeConfig;
use crate::SharedFolderMount;
use std::path::PathBuf;

#[test]
fn percent_encode_segment_escapes_spaces_and_keeps_unreserved() {
    assert_eq!(
        crate::percent_encode_segment("clip-2-guest spaced.txt"),
        "clip-2-guest%20spaced.txt"
    );
    assert_eq!(crate::percent_encode_segment("a+b/c"), "a%2Bb%2Fc");
    assert_eq!(crate::percent_encode_segment("plain-._~"), "plain-._~");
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
async fn options_and_propfind_advertise_dav_class_2_for_macos_read_write_mounts() {
    let fixture = fixture().await;
    let options = request(
        fixture.address,
        b"OPTIONS /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(options.contains("200 OK"), "got: {options}");
    assert!(options.contains("DAV: 1, 2\r\n"), "got: {options}");

    let listing = request(
        fixture.address,
        b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 1\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert!(listing.contains("207 Multi-Status"), "got: {listing}");
    assert!(listing.contains("DAV: 1, 2\r\n"), "got: {listing}");

    let shallow = request(
        fixture.address,
        b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 0\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert!(shallow.contains("207 Multi-Status"), "got: {shallow}");
    assert!(shallow.contains("DAV: 1, 2\r\n"), "got: {shallow}");
}

#[tokio::test]
async fn dav_propfind_streams_a_large_listing_with_an_exact_content_length() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    // Long names so the listing crosses the 64 KiB streaming flush
    // threshold several times: the streamed body's length must still
    // match the Content-Length computed before the first byte.
    for index in 0..600 {
        tokio::fs::write(
            fixture
                .share
                .join(format!("entry-{index:03}-{}", "n".repeat(180))),
            b"",
        )
        .await
        .expect("entry");
    }
    let response = request_bytes(
        fixture.address,
        b"PROPFIND /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nDepth: 1\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    let separator = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("header end");
    let header = String::from_utf8_lossy(&response[..separator]);
    let declared: usize = header
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .expect("content length")
        .trim()
        .parse()
        .expect("numeric content length");
    let body = &response[separator + 4..];
    assert_eq!(
        declared,
        body.len(),
        "streamed body must match the declared Content-Length"
    );
    let body = String::from_utf8_lossy(body);
    assert_eq!(body.matches("<D:response>").count(), 601, "self plus 600");
    assert!(body.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus"));
    assert!(body.ends_with("</D:multistatus>"));
    // Directory order is not defined, but the response must be sorted.
    let first = body.find("entry-000").expect("first entry");
    let middle = body.find("entry-300").expect("middle entry");
    let last = body.find("entry-599").expect("last entry");
    assert!(first < middle && middle < last, "entries must stay sorted");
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

    // Drive-prefixed and colon segments are refused on every host: on
    // Windows `PathBuf::push("C:...")` would replace the share root.
    for target in [
        "/dav/C:secret",
        "/dav/c:",
        "/dav/%43%3Asecret",
        "/dav/sub/C:evil",
    ] {
        let raw = format!(
            "GET {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n"
        );
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(
            response.contains("400 Bad Request"),
            "{target}: got: {response}"
        );
    }
    // A PUT through the same spelling must be refused before any write.
    let response = request(
        fixture.address,
        &http_request("PUT", "/dav/C:evil.txt", b"x"),
    )
    .await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    assert!(!fixture.share.join("evil.txt").exists());

    let response = request(
        fixture.address,
        b"OPTIONS /dav/ HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains("DAV: 1, 2\r\n"), "got: {response}");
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

const LOCK_BODY: &[u8] = b"<?xml version=\"1.0\"?><D:lockinfo xmlns:D=\"DAV\">\
    <D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype>\
    <D:owner><D:href>http://example.test/owner</D:href></D:owner></D:lockinfo>";

#[tokio::test]
async fn dav_lock_blocks_others_and_unlock_releases() {
    let fixture = fixture().await;
    // OPTIONS advertises DAV classes 1 and 2 with LOCK in Allow (the lock
    // subset); class 2 is what makes macOS mount_webdav mount read-write.
    let response = request(
        fixture.address,
        &http_request_extra("OPTIONS", "/dav/", "", b""),
    )
    .await;
    assert!(response.contains("DAV: 1, 2\r\n"), "got: {response}");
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
async fn dav_ancestor_lock_covers_children_and_options_advertises_dav2() {
    let fixture = fixture().await;

    // OPTIONS advertises DAV classes 1 and 2 (LOCK/UNLOCK are the exclusive
    // depth-infinity subset; macOS mount_webdav requires class 2 in the DAV
    // header before it offers writes, as COPY/MOVE are still absent).
    let response = request(
        fixture.address,
        &http_request_extra("OPTIONS", "/dav/", "", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains("DAV: 1, 2\r\n"), "got: {response}");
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

/// A trailing dot or space names the same file on Windows, so the DAV
/// resolver refuses it on every host: it can neither bypass a lock nor
/// overwrite the plain name under a different spelling.
#[tokio::test]
async fn dav_trailing_dot_and_space_segments_are_refused() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share");
    tokio::fs::write(fixture.share.join("plain.txt"), b"data")
        .await
        .expect("file");
    for target in ["/dav/plain.txt.", "/dav/plain.txt%20", "/dav/sub./x.txt"] {
        let response = request(fixture.address, &http_request("PUT", target, b"evil")).await;
        assert!(
            response.contains("400 Bad Request"),
            "{target}: got: {response}"
        );
    }
    assert_eq!(
        tokio::fs::read(fixture.share.join("plain.txt"))
            .await
            .expect("file"),
        b"data"
    );
}

/// A LOCK owner is display metadata: the stored and echoed owner is capped
/// instead of keeping (up to) the whole huge request body for the lock's
/// 24-hour lifetime.
#[tokio::test]
async fn dav_lock_owner_is_capped_in_the_response() {
    let fixture = fixture().await;
    let owner = "o".repeat(64 * 1024);
    let body = format!(
        "<D:lockinfo xmlns:D=\"DAV\"><D:owner><D:href>{owner}</D:href></D:owner></D:lockinfo>"
    );
    let response = request_bytes(
        fixture.address,
        &http_request_extra("LOCK", "/dav/owned.txt", "", body.as_bytes()),
    )
    .await;
    let text = String::from_utf8_lossy(&response).into_owned();
    assert!(text.contains("200 OK"), "got: {text}");
    assert!(!text.contains(&owner), "the whole owner must not be echoed");
    assert!(
        text.contains(&"o".repeat(1024)),
        "the capped owner is echoed"
    );
}

/// Property-based checks for the pure, untrusted-input parsers that are
/// reachable from this test tree: percent-decoding round-trips against the
/// canonical encoder and never panics, and the base64 codec round-trips.
///
/// The lexical share-path resolver and lock-key case-folding live behind
/// private items in `src/dav.rs` / `src/dav/locks.rs`, which are outside
/// this suite's owned files, so their properties are not exercised here;
/// they are covered by the fixed cases in those modules.
mod proptest_props {
    use proptest::prelude::*;

    /// A bounded, mostly-printable string pool (spaces, punctuation, ASCII
    /// letters/digits and multi-byte Unicode) that exercises every percent
    /// encode/decode branch without blowing up the shrink time.
    fn corpus() -> impl Strategy<Value = String> {
        prop::collection::vec(prop::char::range(' ', '\u{10FFFD}'), 0..24)
            .prop_map(|chars| chars.into_iter().collect())
    }

    /// A percent-dense pool that stresses malformed escapes (`%`, `%1`,
    /// `%GG`, runs of `%`) in the never-panics property.
    fn percent_heavy() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                Just('%'),
                prop::char::range('0', '9'),
                prop::char::range('A', 'F'),
                prop::char::range('a', 'f'),
                prop::char::range('!', '~'),
            ],
            0..40,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    proptest! {
        #[test]
        fn percent_decode_round_trips_against_the_reference_encoder(s in corpus()) {
            let encoded = crate::dav::percent_encode_segment(&s);
            prop_assert_eq!(
                crate::dav::percent_decode(&encoded),
                Ok(s.clone()),
                "{:?} -> {:?}",
                s.clone(),
                encoded.clone()
            );
        }

        #[test]
        fn percent_decode_never_panics_on_arbitrary_input(s in percent_heavy()) {
            // The call must return a Result; it must never unwind.
            let _ = crate::dav::percent_decode(&s);
        }

        #[test]
        fn base64_encode_decode_round_trips(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            let encoded = crate::base64_encode(&bytes);
            let decoded = crate::http::base64_decode(&encoded);
            prop_assert!(decoded.is_some(), "{:?} failed to decode", encoded.clone());
            prop_assert_eq!(decoded.unwrap(), bytes);
        }
    }
}
