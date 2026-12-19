//! Policy-limits enforcement tests: every clipboard write route caps
//! decoded payloads at the live policy's `clipboard.limits` (snapshotted
//! per request), not at the historical default constants. A lowered
//! limit rejects what the defaults admitted, a raised limit admits
//! what the defaults rejected, and the default policy keeps the old
//! behaviour byte for byte (pinned by `tests.rs`).

use reims_core::contracts::{ClipboardLimits, ClipboardPolicy, PNG_SIGNATURE};

use crate::http::base64_encode;
use crate::tests::{fixture_with_policy, http_request, request, response_body};
use crate::{
    MAX_BODY_BYTES, MAX_CLIPBOARD_FILES_BYTES, MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_TEXT_BYTES,
    buffered_body_cap,
};

/// A policy allowing every kind, with every limit at `cap` bytes.
fn policy_with_cap(cap: u64) -> ClipboardPolicy {
    ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        limits: ClipboardLimits {
            max_text_bytes: cap,
            max_image_bytes: cap,
            max_files_bytes: cap,
        },
        ..ClipboardPolicy::default()
    }
}

/// A PNG-signature payload of exactly `size` bytes (the signature is
/// the only validity check the image routes run).
fn png_of_size(size: usize) -> Vec<u8> {
    let mut png = PNG_SIGNATURE.to_vec();
    png.resize(size, 0);
    png
}

#[test]
fn buffered_body_cap_equals_the_default_const_at_default_limits() {
    assert_eq!(
        buffered_body_cap(&ClipboardLimits::default()),
        MAX_BODY_BYTES,
        "a default policy must keep the historical buffered-body gate"
    );
    // Lowered limits shrink the gate to the dominant encoded payload
    // plus the 8 MiB envelope slack: at 1 MiB files/image limits the
    // encoding is ceil(1048576/3)*4 = 1398104 bytes.
    let lowered = ClipboardLimits {
        max_text_bytes: 1024,
        max_image_bytes: 1024 * 1024,
        max_files_bytes: 1024 * 1024,
    };
    assert_eq!(buffered_body_cap(&lowered), 1_398_104 + 8 * 1024 * 1024);
    // A raised text limit dominates when it is the largest payload:
    // raw text needs no base64 inflation.
    let text_dominant = ClipboardLimits {
        max_text_bytes: 16 * 1024 * 1024,
        ..lowered
    };
    assert_eq!(
        buffered_body_cap(&text_dominant),
        16 * 1024 * 1024 + 8 * 1024 * 1024
    );
    // A raised files limit grows the gate past the old default, so a
    // full-cap raised payload reaches its handler instead of dying at
    // the read gate.
    let raised_files = ClipboardLimits {
        max_files_bytes: u64::try_from(MAX_CLIPBOARD_FILES_BYTES).expect("fits") * 4,
        ..ClipboardLimits::default()
    };
    assert!(
        buffered_body_cap(&raised_files) > MAX_BODY_BYTES * 3,
        "the gate must scale with a raised files limit"
    );
}

#[tokio::test]
async fn lowered_policy_limits_reject_over_cap_payloads_on_every_route() {
    let (fixture, _handle) = fixture_with_policy(policy_with_cap(16)).await;

    // Legacy text: one byte over the lowered cap is a 413 and stores
    // nothing; exactly at the cap still posts.
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", &[b'x'; 17]),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
    let response = request(fixture.address, &http_request("GET", "/clipboard", b"")).await;
    assert!(response.ends_with("\r\n\r\n"), "got: {response:?}");
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", &[b'x'; 16]),
    )
    .await;
    assert!(
        response.contains("204 No Content"),
        "at-cap text must post: {response}"
    );

    // JSON text one byte over.
    let body = format!(r#"{{"kind":"text","text":"{}"}}"#, "y".repeat(17));
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard.json", body.as_bytes()),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );

    // JSON image one byte over (decoded check), and raw image likewise.
    let body = format!(
        r#"{{"kind":"image","png_base64":"{}"}}"#,
        base64_encode(&png_of_size(17))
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
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/image", &png_of_size(17)),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );

    // JSON files: a single entry one byte over the total cap (decoded
    // check), then two entries that fit individually but push the
    // running total over.
    for files in [
        format!(
            r#"{{"kind":"files","files":[{{"name":"a.txt","data_base64":"{}"}}]}}"#,
            base64_encode(b"0123456789abcdefg")
        ),
        format!(
            r#"{{"kind":"files","files":[{{"name":"a.txt","data_base64":"{}"}},{{"name":"b.txt","data_base64":"{}"}}]}}"#,
            base64_encode(b"012345678"),
            base64_encode(b"01234567"),
        ),
    ] {
        let response = request(
            fixture.address,
            &http_request("POST", "/clipboard.json", files.as_bytes()),
        )
        .await;
        assert!(
            response.contains("413 Payload Too Large"),
            "got: {response}"
        );
    }

    // Guest from-files registration reads the lowered cap from the
    // same snapshot (metadata pre-check, before any read).
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join("a.txt"), b"0123456789abcdefg")
        .await
        .expect("a.txt");
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/from-files", b"name=a.txt\n"),
    )
    .await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
}

/// The buffered-body read gate follows the live policy too: a declared
/// body over the derived cap is refused with 413 before any of it is
/// read. Only the header block is sent, so a server that tried to buffer
/// the declared body first could never answer.
#[tokio::test]
async fn lowered_policy_shrinks_the_read_gate_before_the_body() {
    let limits = ClipboardLimits {
        max_text_bytes: 16,
        max_image_bytes: 16,
        max_files_bytes: 16,
    };
    let (fixture, _handle) = fixture_with_policy(policy_with_cap(16)).await;
    let over_cap = buffered_body_cap(&limits) + 1;
    let raw = format!(
        "POST /clipboard HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {over_cap}\r\n\r\n"
    );
    let response = request(fixture.address, raw.as_bytes()).await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
}

#[tokio::test]
async fn raised_policy_limits_admit_payloads_over_the_old_defaults() {
    let policy = ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        limits: ClipboardLimits {
            max_text_bytes: u64::try_from(MAX_CLIPBOARD_TEXT_BYTES).expect("fits") + 8,
            max_image_bytes: u64::try_from(MAX_CLIPBOARD_IMAGE_BYTES).expect("fits") + 8,
            ..ClipboardLimits::default()
        },
        ..ClipboardPolicy::default()
    };
    let (fixture, _handle) = fixture_with_policy(policy).await;

    // Legacy and JSON text one byte over the *old* default cap post
    // under the raised limit (the default-policy rejection of the
    // same sizes is pinned in `tests.rs`).
    let over_default = vec![b'x'; MAX_CLIPBOARD_TEXT_BYTES + 1];
    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard", &over_default),
    )
    .await;
    assert!(
        response.contains("204 No Content"),
        "raised text limit must admit: {response}"
    );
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
        response.contains("204 No Content"),
        "raised text limit must admit: {response}"
    );

    // Raw image one byte over the old default cap likewise.
    let response = request(
        fixture.address,
        &http_request(
            "POST",
            "/clipboard/image",
            &png_of_size(MAX_CLIPBOARD_IMAGE_BYTES + 1),
        ),
    )
    .await;
    assert!(
        response.contains("204 No Content"),
        "raised image limit must admit: {response}"
    );
}

#[tokio::test]
async fn raised_files_limit_admits_from_files_over_the_old_default() {
    let policy = ClipboardPolicy {
        sync_files: true,
        sync_images: true,
        limits: ClipboardLimits {
            max_files_bytes: u64::try_from(MAX_CLIPBOARD_FILES_BYTES).expect("fits") + 8,
            ..ClipboardLimits::default()
        },
        ..ClipboardPolicy::default()
    };
    let (fixture, _handle) = fixture_with_policy(policy).await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    // A sparse over-default file: the logical length is what the
    // metadata pre-check (and the meta advertisement) sees.
    let file = tokio::fs::File::create(fixture.share.join("big.bin"))
        .await
        .expect("big.bin");
    file.set_len(u64::try_from(MAX_CLIPBOARD_FILES_BYTES).expect("fits") + 1)
        .await
        .expect("sparse length");
    drop(file);

    let response = request(
        fixture.address,
        &http_request("POST", "/clipboard/from-files", b"name=big.bin\n"),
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
        response.contains(&format!(
            "name=big.bin\nsize={}\n",
            MAX_CLIPBOARD_FILES_BYTES + 1
        )),
        "got: {response:?}"
    );
}
