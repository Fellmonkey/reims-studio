//! Equivalence tests pinning the guest-agent mirrors of `reims-core`
//! helpers to their canonical host-side spellings.
//!
//! The guest binary keeps no production dependency on `reims-core`
//! (binary leanness), so its mirrors are aligned by hand and pinned here;
//! `reims-core` is only a dev-dependency of this crate. Private mirrors
//! (the share base64 encoder, the input-drain decoder, the clipboard-name
//! policy and the SLIRP gateway constant) are pinned by unit tests next
//! to their definitions; this file covers the public surface.

use reims_guest_agent::{
    PNG_SIGNATURE, has_png_signature, parse_http_date_epoch, percent_encode_path,
    percent_encode_segment,
};

#[test]
fn percent_encoders_match_the_core_spellings() {
    let corpus = [
        "",
        "plain-._~",
        "a b",
        "a+b/c",
        "отчёт (1).pdf",
        "a:b",
        "a?b#c%d",
        "line\nbreak",
        "🚀",
        "%41",
    ];
    for input in corpus {
        assert_eq!(
            percent_encode_segment(input),
            reims_core::units::percent_encode_segment(input),
            "segment {input:?}"
        );
        // The DAV path keeps only `/`. Core's own `percent_encode_path`
        // keeps `/` AND `:` (the file-URI spelling), so this mirror is
        // pinned to `percent_encode_with(.., b"/")`: the two spellings
        // must never be interchanged.
        assert_eq!(
            percent_encode_path(input),
            reims_core::units::percent_encode_with(input, b"/"),
            "path {input:?}"
        );
    }
    assert_eq!(percent_encode_path("a:b"), "a%3Ab");
    assert_eq!(reims_core::units::percent_encode_path("a:b"), "a:b");
}

#[test]
fn http_date_parser_agrees_with_core_days_from_civil() {
    // (header text, year, month, day, hour, minute, second) after the
    // epoch: the expected second count is computed with core's civil-date
    // conversion, so the guest's hand-rolled copy cannot drift from it.
    let cases = [
        ("Thu, 01 Jan 1970 00:00:00 GMT", 1970, 1, 1, 0, 0, 0),
        ("Thu, 01 Jan 1970 00:00:01 GMT", 1970, 1, 1, 0, 0, 1),
        ("Fri, 02 Jan 1970 00:00:00 GMT", 1970, 1, 2, 0, 0, 0),
        ("Wed, 21 Oct 2015 07:28:00 GMT", 2015, 10, 21, 7, 28, 0),
        ("Sat, 29 Feb 2020 12:34:56 GMT", 2020, 2, 29, 12, 34, 56),
        ("Tue, 31 Dec 2024 23:59:59 GMT", 2024, 12, 31, 23, 59, 59),
        ("Sun, 01 Jan 2034 00:00:00 GMT", 2034, 1, 1, 0, 0, 0),
    ];
    for (text, year, month, day, hour, minute, second) in cases {
        let seconds = reims_core::units::days_from_civil(year, month, day) * 86_400
            + i64::from(hour) * 3_600
            + i64::from(minute) * 60
            + i64::from(second);
        let expected = u64::try_from(seconds).expect("case is after the epoch");
        assert_eq!(parse_http_date_epoch(text), Some(expected), "{text}");
    }
    for bad in [
        "",
        "Wed, 21 Oct 2015 07:28 GMT",
        "Wed, 21 Oct 2015 24:00:00 GMT",
        "Wed, 21 Xxx 2015 07:28:00 GMT",
        "Wed, 00 Oct 2015 07:28:00 GMT",
        "Wed, 21 Oct 2015 07:28:00",
    ] {
        assert_eq!(parse_http_date_epoch(bad), None, "{bad:?}");
    }
}

#[test]
fn portal_upload_header_matches_the_bridge_constant() {
    // The guest spells the portal upload-batch header itself (no bridge
    // production dependency); the bridge is a dev-dependency, so pin it.
    assert_eq!(
        reims_guest_agent::PORTAL_UPLOAD_ID_HEADER,
        reims_guest_bridge::PORTAL_UPLOAD_ID_HEADER
    );
}

#[test]
fn png_signature_matches_the_core_contract() {
    assert_eq!(PNG_SIGNATURE, reims_core::contracts::PNG_SIGNATURE);
    for bytes in [
        &b""[..],
        b"\x89PNG",
        &PNG_SIGNATURE,
        &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00],
        &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0B],
    ] {
        assert_eq!(
            has_png_signature(bytes),
            reims_core::contracts::has_png_signature(bytes),
            "{bytes:?}"
        );
    }
}
