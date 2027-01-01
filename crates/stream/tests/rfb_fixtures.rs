//! Fixture-driven integration tests for the RFB client.

mod common;
#[path = "common/rfb_fixture_util.rs"]
mod fixture_util;

use std::sync::{Arc, Mutex};

use common::read_fixture;
use reims_stream::damage::DamageRegion;
use reims_stream::rfb::{
    ENCODINGS, PIXEL_FORMAT_BGRX, RfbClient, RfbConfig, RfbEvent, RfbLimits, RfbState, SharedFrame,
};
use reims_stream::types::{FrameBuffer, Rect};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct CasesFile {
    limits: LimitsCase,
    pixel_format_hex: String,
    set_pixel_format_hex: String,
    encodings: Vec<i32>,
    set_encodings_hex: String,
    vnc_auth: VncAuthCase,
    client_prefixes: ClientPrefixes,
    valid: Vec<ValidCase>,
    vnc_auth_reject: RejectCase,
    invalid: Vec<InvalidCase>,
    incomplete: Vec<IncompleteCase>,
}

#[derive(Debug, Deserialize)]
struct LimitsCase {
    max_width: u16,
    max_height: u16,
    max_server_name: usize,
    max_rects_per_update: u16,
    max_cursor_dim: u16,
    max_cut_text_bytes: usize,
}

#[derive(Debug, Deserialize)]
struct VncAuthCase {
    password: String,
    challenge_hex: String,
    key_munged_hex: String,
    response_hex: String,
}

#[derive(Debug, Deserialize)]
struct ClientPrefixes {
    client_prefix_none_hex: String,
    none_requests_disabled_prefix_hex: String,
    client_prefix_vnc_hex: String,
}

#[derive(Debug, Clone, Deserialize)]
struct FixtureConfig {
    password: Option<String>,
    requests_enabled: bool,
    shared: bool,
}

#[derive(Debug, Deserialize)]
struct ValidCase {
    name: String,
    file: String,
    config: FixtureConfig,
    byte_by_byte_same_events: bool,
    events: Vec<ExpectedEvent>,
    outgoing_hex: String,
    final_fb: FinalFb,
    cursor_final: CursorFinal,
}

#[derive(Debug, Deserialize)]
struct FinalFb {
    width: u16,
    height: u16,
    bytes: usize,
    sha256: String,
}

#[derive(Debug, Deserialize)]
struct CursorFinal {
    width: u16,
    height: u16,
    hotspot: [u16; 2],
    rgba_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
enum ExpectedEvent {
    #[serde(rename = "ready")]
    Ready {
        width: u16,
        height: u16,
        name: String,
    },
    #[serde(rename = "damage")]
    Damage { full: bool, bounds: [i32; 4] },
    #[serde(rename = "cursor")]
    Cursor {
        width: u16,
        height: u16,
        hotspot: [u16; 2],
        rgba_sha256: String,
    },
    #[serde(rename = "bell")]
    Bell,
    #[serde(rename = "cut_text")]
    CutText { text: String },
}

#[derive(Debug, Deserialize)]
struct RejectCase {
    file: String,
    config: FixtureConfig,
    error: String,
    error_detail: Option<Value>,
    outgoing_before_error_hex: String,
}

#[derive(Debug, Deserialize)]
struct InvalidCase {
    file: String,
    config: FixtureConfig,
    error: String,
    error_detail: Option<Value>,
    events_before_error: Option<Vec<ExpectedEvent>>,
}

#[derive(Debug, Deserialize)]
struct IncompleteCase {
    file: String,
    config: FixtureConfig,
    events: Vec<ExpectedEvent>,
}

fn load_cases() -> CasesFile {
    let raw = read_fixture("rfb_cases.json");
    serde_json::from_slice(&raw).unwrap_or_else(|error| panic!("invalid rfb_cases.json: {error}"))
}

fn client_for(config: &FixtureConfig) -> (RfbClient, SharedFrame) {
    let frame: SharedFrame = Arc::new(Mutex::new(FrameBuffer::new(0, 0)));
    let client = RfbClient::new(
        RfbConfig {
            password: config.password.clone(),
            limits: RfbLimits::default(),
            requests_enabled: config.requests_enabled,
            shared: config.shared,
        },
        Arc::clone(&frame),
    );
    (client, frame)
}

fn frame_snapshot(frame: &SharedFrame) -> (u16, u16, Vec<u8>) {
    let guard = frame
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    (guard.width, guard.height, guard.pixels().to_vec())
}

fn region_bounds(region: &DamageRegion) -> Rect {
    let mut bounds = Rect::EMPTY;
    for &rect in region.rects() {
        bounds = bounds.union_bounds(rect);
    }
    bounds
}

fn assert_events(actual: &[RfbEvent], expected: &[ExpectedEvent], context: &str) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "{context}: event count mismatch actual={actual:?}"
    );
    for (index, (actual_event, expected_event)) in actual.iter().zip(expected).enumerate() {
        let label = format!("{context} event #{index}");
        match (actual_event, expected_event) {
            (
                RfbEvent::Ready {
                    width,
                    height,
                    name,
                },
                ExpectedEvent::Ready {
                    width: expected_width,
                    height: expected_height,
                    name: expected_name,
                },
            ) => {
                assert_eq!(width, expected_width, "{label}");
                assert_eq!(height, expected_height, "{label}");
                assert_eq!(name, expected_name, "{label}");
            }
            (
                RfbEvent::Damage { region, full, .. },
                ExpectedEvent::Damage {
                    full: expected_full,
                    bounds,
                },
            ) => {
                assert_eq!(full, expected_full, "{label}");
                let bounds_rect = region_bounds(region);
                assert!(
                    !bounds_rect.is_empty() && region.len() <= 16,
                    "{label}: bad region {region:?}"
                );
                assert_eq!(
                    [bounds_rect.x, bounds_rect.y, bounds_rect.w, bounds_rect.h],
                    *bounds,
                    "{label}"
                );
            }
            (
                RfbEvent::Cursor(image),
                ExpectedEvent::Cursor {
                    width,
                    height,
                    hotspot,
                    rgba_sha256,
                },
            ) => {
                assert_eq!(image.width, *width, "{label}");
                assert_eq!(image.height, *height, "{label}");
                assert_eq!([image.hotspot_x, image.hotspot_y], *hotspot, "{label}");
                assert_eq!(
                    image.pixels.len(),
                    usize::from(*width) * usize::from(*height) * 4,
                    "{label}"
                );
                assert_eq!(
                    fixture_util::sha256_hex(&image.pixels),
                    *rgba_sha256,
                    "{label}"
                );
            }
            (RfbEvent::Bell, ExpectedEvent::Bell) => {}
            (RfbEvent::CutText(text), ExpectedEvent::CutText { text: expected }) => {
                assert_eq!(text, expected, "{label}");
            }
            (actual_event, expected_event) => {
                panic!("{label}: unexpected actual={actual_event:?} expected={expected_event:?}");
            }
        }
    }
}

#[test]
fn fixture_limits_constants_and_vnc_known_answer_match() {
    let cases = load_cases();
    let limits = cases.limits;
    assert_eq!(
        RfbLimits::default(),
        RfbLimits {
            max_width: limits.max_width,
            max_height: limits.max_height,
            max_server_name: limits.max_server_name,
            max_rects_per_update: limits.max_rects_per_update,
            max_cursor_dim: limits.max_cursor_dim,
            max_cut_text_bytes: limits.max_cut_text_bytes,
        }
    );
    assert_eq!(
        fixture_util::hex_lower(&PIXEL_FORMAT_BGRX),
        cases.pixel_format_hex
    );
    let mut set_pixel_format = vec![0u8, 0, 0, 0];
    set_pixel_format.extend_from_slice(&PIXEL_FORMAT_BGRX);
    assert_eq!(
        fixture_util::hex_lower(&set_pixel_format),
        cases.set_pixel_format_hex
    );
    assert_eq!(ENCODINGS.to_vec(), cases.encodings);
    let mut set_encodings = vec![2u8, 0, 0, 5];
    for encoding in ENCODINGS {
        set_encodings.extend_from_slice(&encoding.to_be_bytes());
    }
    assert_eq!(
        fixture_util::hex_lower(&set_encodings),
        cases.set_encodings_hex
    );
    assert_eq!(
        fixture_util::vnc_munged_key_hex(&cases.vnc_auth.password),
        cases.vnc_auth.key_munged_hex
    );
    assert_eq!(
        cases.client_prefixes.client_prefix_none_hex,
        cases.client_prefixes.none_requests_disabled_prefix_hex
    );
    assert!(
        cases
            .client_prefixes
            .client_prefix_vnc_hex
            .contains(&cases.vnc_auth.response_hex)
    );
    let vnc_fixture = fixture_util::hex_lower(&read_fixture("rfb_vnc_auth_session.bin"));
    assert!(vnc_fixture.contains(&cases.vnc_auth.challenge_hex));
    assert_eq!(
        fixture_util::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        fixture_util::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn valid_fixture_sessions_match_expectations() {
    let cases = load_cases();
    for case in &cases.valid {
        let bytes = read_fixture(&case.file);
        let (mut client, frame) = client_for(&case.config);
        let events = client.push_bytes(&bytes).unwrap();
        assert_events(&events, &case.events, &case.name);
        assert_eq!(
            fixture_util::hex_lower(&client.poll_outgoing()),
            case.outgoing_hex,
            "{}",
            case.name
        );
        assert_eq!(
            client.dimensions(),
            (case.final_fb.width, case.final_fb.height)
        );
        assert_eq!(client.state(), RfbState::Normal);
        assert!(client.awaiting_update());
        let (width, height, pixels) = frame_snapshot(&frame);
        assert_eq!((width, height), (case.final_fb.width, case.final_fb.height));
        assert_eq!(pixels.len(), case.final_fb.bytes);
        assert_eq!(
            fixture_util::sha256_hex(&pixels),
            case.final_fb.sha256,
            "{}",
            case.name
        );
        let cursor = client.cursor().expect("cursor set after session");
        assert_eq!(cursor.width, case.cursor_final.width);
        assert_eq!(cursor.height, case.cursor_final.height);
        assert_eq!(
            [cursor.hotspot_x, cursor.hotspot_y],
            case.cursor_final.hotspot
        );
        assert_eq!(
            fixture_util::sha256_hex(&cursor.pixels),
            case.cursor_final.rgba_sha256,
            "{}",
            case.name
        );

        if case.byte_by_byte_same_events {
            let (mut byte_client, byte_frame) = client_for(&case.config);
            let mut byte_events = Vec::new();
            for byte in &bytes {
                byte_events.extend(byte_client.push_bytes(&[*byte]).unwrap());
            }
            assert_eq!(byte_events, events, "{}", case.name);
            assert_eq!(
                fixture_util::hex_lower(&byte_client.poll_outgoing()),
                case.outgoing_hex,
                "{}",
                case.name
            );
            let (byte_width, byte_height, byte_pixels) = frame_snapshot(&byte_frame);
            assert_eq!((byte_width, byte_height), (width, height));
            assert_eq!(byte_pixels, pixels, "{}", case.name);
            assert_eq!(byte_client.cursor(), Some(cursor), "{}", case.name);
        }
    }
}

#[test]
fn requests_disabled_handshake_and_sessions_emit_prefix_only() {
    let cases = load_cases();
    let none_case = cases
        .valid
        .iter()
        .find(|case| case.name == "rfb_none_session")
        .expect("none session case");
    let mut disabled_config = none_case.config.clone();
    disabled_config.requests_enabled = false;
    let (mut none_client, _) = client_for(&disabled_config);
    let events = none_client
        .push_bytes(&read_fixture(&none_case.file))
        .unwrap();
    assert_events(&events, &none_case.events, "disabled none session");
    assert_eq!(
        fixture_util::hex_lower(&none_client.poll_outgoing()),
        cases.client_prefixes.none_requests_disabled_prefix_hex
    );
    assert!(!none_client.awaiting_update());
    assert_eq!(fixture_util::hex_lower(&none_client.poll_outgoing()), "");

    let vnc_case = cases
        .valid
        .iter()
        .find(|case| case.name == "rfb_vnc_auth_session")
        .expect("vnc session case");
    let mut vnc_config = vnc_case.config.clone();
    vnc_config.requests_enabled = false;
    let (mut vnc_client, _) = client_for(&vnc_config);
    let events = vnc_client
        .push_bytes(&read_fixture(&vnc_case.file))
        .unwrap();
    assert_events(&events, &vnc_case.events, "disabled vnc session");
    assert_eq!(
        fixture_util::hex_lower(&vnc_client.poll_outgoing()),
        cases.client_prefixes.client_prefix_vnc_hex
    );
    assert!(!vnc_client.awaiting_update());
}

#[test]
fn vnc_auth_reject_fixture_fails_after_response() {
    let cases = load_cases();
    let reject = &cases.vnc_auth_reject;
    let bytes = read_fixture(&reject.file);
    let (mut client, _) = client_for(&reject.config);
    let error = client.push_bytes(&bytes).unwrap_err();
    fixture_util::assert_error_matches(&error, &reject.error, reject.error_detail.as_ref());
    assert_eq!(
        fixture_util::hex_lower(&client.poll_outgoing()),
        reject.outgoing_before_error_hex
    );
    assert_eq!(client.state(), RfbState::Failed);

    let (mut byte_client, _) = client_for(&reject.config);
    let mut byte_error = None;
    for byte in &bytes {
        match byte_client.push_bytes(&[*byte]) {
            Ok(events) => assert!(events.is_empty()),
            Err(error) => {
                byte_error = Some(error);
                break;
            }
        }
    }
    assert_eq!(byte_error, Some(error.clone()));
    assert_eq!(
        fixture_util::hex_lower(&byte_client.poll_outgoing()),
        reject.outgoing_before_error_hex
    );
    assert_eq!(byte_client.push_bytes(&[0]).unwrap_err(), error);
}

#[test]
fn invalid_fixtures_match_errors_and_events_before_error() {
    let cases = load_cases();
    for case in &cases.invalid {
        let bytes = read_fixture(&case.file);
        let (mut client, _) = client_for(&case.config);
        let error = client.push_bytes(&bytes).unwrap_err();
        fixture_util::assert_error_matches(&error, &case.error, case.error_detail.as_ref());
        assert_eq!(
            client.push_bytes(&[0x00]).unwrap_err(),
            error,
            "{}",
            case.file
        );

        let (mut partial, _) = client_for(&case.config);
        let mut events = Vec::new();
        let mut partial_error = None;
        for byte in &bytes {
            match partial.push_bytes(&[*byte]) {
                Ok(events_in_chunk) => events.extend(events_in_chunk),
                Err(error) => {
                    partial_error = Some(error);
                    break;
                }
            }
        }
        assert!(
            partial_error.is_some(),
            "{}: no error byte-by-byte",
            case.file
        );
        match &case.events_before_error {
            Some(expected) => assert_events(&events, expected, &case.file),
            None => assert!(
                events.is_empty(),
                "{}: unexpected events before error: {events:?}",
                case.file
            ),
        }
    }
}

#[test]
fn incomplete_fixtures_emit_exact_events_and_never_error() {
    let cases = load_cases();
    for case in &cases.incomplete {
        let bytes = read_fixture(&case.file);
        let (mut client, _) = client_for(&case.config);
        let events = client.push_bytes(&bytes).unwrap();
        assert_events(&events, &case.events, &case.file);

        let (mut byte_client, _) = client_for(&case.config);
        let mut byte_events = Vec::new();
        for byte in &bytes {
            byte_events.extend(byte_client.push_bytes(&[*byte]).unwrap());
        }
        assert_events(&byte_events, &case.events, &case.file);
    }
}
