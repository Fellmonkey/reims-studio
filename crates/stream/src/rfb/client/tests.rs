use std::sync::Arc;

use super::test_support::*;
use super::*;
use crate::rfb::{ENCODINGS, PIXEL_FORMAT_BGRX, RfbConfig, RfbError, RfbLimits, RfbState};

fn expect_outgoing(client: &mut RfbClient, expected: &[u8]) {
    assert_eq!(client.poll_outgoing(), expected);
}

#[test]
fn limits_and_constants_match_contract() {
    let limits = RfbLimits::default();
    assert_eq!(limits.max_width, 5120);
    assert_eq!(limits.max_height, 2160);
    assert_eq!(limits.max_server_name, 4096);
    assert_eq!(limits.max_rects_per_update, 16384);
    assert_eq!(limits.max_cursor_dim, 512);
    assert_eq!(limits.max_cut_text_bytes, 65536);
    assert_eq!(
        PIXEL_FORMAT_BGRX,
        [
            0x20, 0x18, 0x00, 0x01, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF, 0x10, 0x08, 0x00, 0x00,
            0x00, 0x00
        ]
    );
    assert_eq!(ENCODINGS, [0, -223, -308, -314, -239]);

    let defaults = RfbConfig::default();
    assert!(defaults.password.is_none());
    assert!(defaults.requests_enabled);
    assert!(defaults.shared);
    assert_eq!(defaults.limits, limits);
}

#[test]
fn debug_output_redacts_password() {
    let config = RfbConfig {
        password: Some("s3cret-pw".to_owned()),
        ..RfbConfig::default()
    };
    let debug = format!("{config:?}");
    assert!(debug.contains("<redacted>"), "{debug}");
    assert!(!debug.contains("s3cret-pw"), "{debug}");
    let (client, _) = new_client(config);
    let debug = format!("{client:?}");
    assert!(!debug.contains("s3cret-pw"), "{debug}");
    let none = format!("{:?}", RfbConfig::default());
    assert!(none.contains("password: None"), "{none}");
}

#[test]
fn none_handshake_ready_and_outgoing() {
    let (mut client, frame) = new_client(test_config(None, true));
    assert_eq!(client.state(), RfbState::AwaitVersion);
    assert_eq!(client.dimensions(), (0, 0));
    assert_eq!(client.server_name(), "");
    assert!(!client.awaiting_update());
    assert!(client.cursor().is_none());
    assert!(Arc::ptr_eq(client.frame(), &frame));
    assert!(client.poll_outgoing().is_empty());

    let events = feed_ok(&mut client, &handshake_none(64, 48, b"Test"));
    assert_eq!(events, vec![ready_event(64, 48, "Test")]);
    assert_eq!(client.state(), RfbState::Normal);
    assert_eq!(client.dimensions(), (64, 48));
    assert_eq!(client.server_name(), "Test");
    assert!(client.awaiting_update());
    {
        let shared = lock_frame(&frame);
        assert_eq!(shared.dims(), (64, 48));
        assert_eq!(shared.byte_len(), 64 * 48 * 4);
        assert!(shared.pixels().iter().all(|&byte| byte == 0));
    }
    let mut expected = prefix_none();
    expected.extend_from_slice(&fur(false, 64, 48));
    expect_outgoing(&mut client, &expected);
    assert!(client.poll_outgoing().is_empty());
}

#[test]
fn shared_false_sends_client_init_zero() {
    let mut config = test_config(None, false);
    config.shared = false;
    let (mut client, _) = new_client(config);
    let events = feed_ok(&mut client, &handshake_none(8, 6, b""));
    assert_eq!(events, vec![ready_event(8, 6, "")]);
    expect_outgoing(&mut client, &client_prefix(1, 0));
}

#[test]
fn requests_disabled_handshake_has_no_request_traffic() {
    let (mut client, _) = new_client(test_config(None, false));
    let events = feed_ok(&mut client, &handshake_none(64, 48, b"T"));
    assert_eq!(events, vec![ready_event(64, 48, "T")]);
    expect_outgoing(&mut client, &prefix_none());
    assert!(!client.awaiting_update());
    assert!(!client.requests_enabled());

    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    assert!(!client.awaiting_update());
    assert!(client.poll_outgoing().is_empty());

    client.set_requests_enabled(true);
    assert!(client.requests_enabled());
    assert!(client.awaiting_update());
    expect_outgoing(&mut client, &fur(true, 64, 48));

    client.set_requests_enabled(false);
    assert!(client.awaiting_update());
    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    assert!(!client.awaiting_update());
    assert!(client.poll_outgoing().is_empty());

    client.request_full_refresh();
    assert!(client.poll_outgoing().is_empty());
    client.set_requests_enabled(true);
    assert_eq!(client.poll_outgoing(), fur(false, 64, 48));
    assert!(client.awaiting_update());
    assert_eq!(client.dimensions(), (64, 48));
}

#[test]
fn request_full_refresh_defers_until_update_completes() {
    let (mut client, _) = new_client(test_config(None, true));
    feed_ok(&mut client, &handshake_none(64, 48, b"T"));
    let mut expected = prefix_none();
    expected.extend_from_slice(&fur(false, 64, 48));
    expect_outgoing(&mut client, &expected);

    client.request_full_refresh();
    assert!(client.poll_outgoing().is_empty());
    assert!(client.awaiting_update());

    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    expect_outgoing(&mut client, &fur(false, 64, 48));
    assert!(client.awaiting_update());

    feed_ok(&mut client, &fb_update(&[]));
    expect_outgoing(&mut client, &fur(true, 64, 48));
}

#[test]
fn request_full_refresh_now_supersedes_an_in_flight_request() {
    let (mut client, _) = new_client(test_config(None, true));
    feed_ok(&mut client, &handshake_none(64, 48, b"T"));
    let mut expected = prefix_none();
    expected.extend_from_slice(&fur(false, 64, 48));
    expect_outgoing(&mut client, &expected);

    client.request_full_refresh();
    assert!(client.poll_outgoing().is_empty());
    assert!(client.awaiting_update());

    client.request_full_refresh_now();
    assert_eq!(client.poll_outgoing(), fur(false, 64, 48));
    assert!(client.awaiting_update());

    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    assert_eq!(client.poll_outgoing(), fur(true, 64, 48));
    assert!(client.awaiting_update());
}

#[test]
fn request_full_refresh_now_while_disabled_arms_pending_full() {
    let (mut client, _) = new_client(test_config(None, false));
    feed_ok(&mut client, &handshake_none(16, 12, b"X"));
    expect_outgoing(&mut client, &prefix_none());
    client.set_requests_enabled(true);
    assert_eq!(client.poll_outgoing(), fur(true, 16, 12));
    client.set_requests_enabled(false);
    assert!(client.awaiting_update());

    client.request_full_refresh_now();
    assert!(client.poll_outgoing().is_empty());
    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    assert!(!client.awaiting_update());
    assert!(client.poll_outgoing().is_empty());

    client.set_requests_enabled(true);
    assert_eq!(client.poll_outgoing(), fur(false, 16, 12));
    assert!(client.awaiting_update());
}

#[test]
fn request_full_refresh_before_ready_is_used_by_initial_request() {
    let (mut client, _) = new_client(test_config(None, true));
    client.request_full_refresh();
    feed_ok(&mut client, &handshake_none(16, 12, b"X"));
    let mut expected = prefix_none();
    expected.extend_from_slice(&fur(false, 16, 12));
    expect_outgoing(&mut client, &expected);
    feed_ok(&mut client, &fb_update(&[]));
    expect_outgoing(&mut client, &fur(true, 16, 12));

    let (mut disabled, _) = new_client(test_config(None, false));
    disabled.request_full_refresh();
    feed_ok(&mut disabled, &handshake_none(16, 12, b"X"));
    assert!(!disabled.awaiting_update());
    expect_outgoing(&mut disabled, &prefix_none());
    disabled.set_requests_enabled(true);
    expect_outgoing(&mut disabled, &fur(false, 16, 12));

    let (mut enabled_later, _) = new_client(test_config(None, false));
    enabled_later.set_requests_enabled(true);
    feed_ok(&mut enabled_later, &handshake_none(16, 12, b"X"));
    let mut expected = prefix_none();
    expected.extend_from_slice(&fur(false, 16, 12));
    expect_outgoing(&mut enabled_later, &expected);
}

#[test]
fn security_selection_matrix() {
    let (mut client, _) = new_client(test_config(None, true));
    let events = feed_ok(&mut client, &handshake_prefix(&[1, 2]));
    assert!(events.is_empty());
    assert_eq!(client.state(), RfbState::AwaitSecurityResult);
    let mut expected = BANNER.to_vec();
    expected.push(1);
    expect_outgoing(&mut client, &expected);

    let (mut client, _) = new_client(test_config(Some("reims123"), true));
    feed_ok(&mut client, &handshake_prefix(&[1, 2]));
    assert_eq!(client.state(), RfbState::AwaitVncChallenge);
    let mut expected = BANNER.to_vec();
    expected.push(2);
    expect_outgoing(&mut client, &expected);
    feed_ok(&mut client, &VNC_CHALLENGE[..10]);
    assert!(client.poll_outgoing().is_empty());
    feed_ok(&mut client, &VNC_CHALLENGE[10..]);
    assert_eq!(client.state(), RfbState::AwaitSecurityResult);
    expect_outgoing(&mut client, &VNC_RESPONSE);
    feed_ok(&mut client, &0u32.to_be_bytes());
    assert_eq!(client.state(), RfbState::AwaitServerInit);
    assert_eq!(client.poll_outgoing(), vec![1]);

    let error_cases: [(Option<&str>, &[u8], RfbError); 6] = [
        (Some("reims123"), &[1], RfbError::AuthUnavailable),
        (None, &[2], RfbError::PasswordRequired),
        (None, &[16], RfbError::UnsupportedSecurityTypes(vec![16])),
        (
            Some("x"),
            &[16],
            RfbError::UnsupportedSecurityTypes(vec![16]),
        ),
        (None, &[16, 2], RfbError::PasswordRequired),
        (Some("x"), &[16, 1], RfbError::AuthUnavailable),
    ];
    for (password, types, expected_error) in error_cases {
        let (mut client, _) = new_client(test_config(password, true));
        let error = client.push_bytes(&handshake_prefix(types)).unwrap_err();
        assert_eq!(error, expected_error, "types={types:?}");
        assert_eq!(client.state(), RfbState::Failed);
        expect_outgoing(&mut client, BANNER);
    }

    let (mut client, _) = new_client(test_config(None, true));
    let error = client
        .push_bytes(&handshake_prefix(&[16, 255]))
        .unwrap_err();
    assert_eq!(error, RfbError::UnsupportedSecurityTypes(vec![16, 255]));
}

#[test]
fn security_failure_reason_and_limit() {
    let reason = b"no security";
    let mut bytes = BANNER.to_vec();
    bytes.push(0);
    bytes.extend_from_slice(&u32::try_from(reason.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(reason);
    let (mut client, _) = new_client(test_config(None, true));
    let events = feed_ok(&mut client, &bytes[..14]);
    assert!(events.is_empty());
    let error = client.push_bytes(&bytes[14..]).unwrap_err();
    assert_eq!(error, RfbError::SecurityFailure("no security".to_owned()));
    assert_eq!(client.state(), RfbState::Failed);
    expect_outgoing(&mut client, BANNER);

    let mut empty = BANNER.to_vec();
    empty.push(0);
    empty.extend_from_slice(&0u32.to_be_bytes());
    let (mut client, _) = new_client(test_config(None, true));
    assert_eq!(
        client.push_bytes(&empty).unwrap_err(),
        RfbError::SecurityFailure(String::new())
    );

    let mut too_long = BANNER.to_vec();
    too_long.push(0);
    too_long.extend_from_slice(&4097u32.to_be_bytes());
    let (mut client, _) = new_client(test_config(None, true));
    assert_eq!(
        client.push_bytes(&too_long).unwrap_err(),
        RfbError::Limit("security failure reason")
    );

    let reason = vec![b'a'; 4096];
    let mut max = BANNER.to_vec();
    max.push(0);
    max.extend_from_slice(&4096u32.to_be_bytes());
    max.extend_from_slice(&reason);
    let (mut client, _) = new_client(test_config(None, true));
    let error = client.push_bytes(&max).unwrap_err();
    assert_eq!(error, RfbError::SecurityFailure("a".repeat(4096)));
}

#[test]
fn vnc_auth_success_and_reject() {
    let (mut client, frame) = new_client(test_config(Some("reims123"), true));
    let events = feed_ok(&mut client, &handshake_vnc(32, 24, b"VNC"));
    assert_eq!(events, vec![ready_event(32, 24, "VNC")]);
    let mut expected = prefix_vnc();
    expected.extend_from_slice(&fur(false, 32, 24));
    expect_outgoing(&mut client, &expected);
    assert_eq!(client.state(), RfbState::Normal);
    assert_eq!(client.dimensions(), (32, 24));
    assert_eq!(lock_frame(&frame).dims(), (32, 24));

    let reason = b"Authentication failed";
    let mut bytes = BANNER.to_vec();
    bytes.extend_from_slice(&security_list(&[2]));
    bytes.extend_from_slice(&VNC_CHALLENGE);
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&u32::try_from(reason.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(reason);
    let (mut client, _) = new_client(test_config(Some("reims123"), true));
    let error = client.push_bytes(&bytes).unwrap_err();
    assert_eq!(
        error,
        RfbError::AuthFailed(Some("Authentication failed".to_owned()))
    );
    assert_eq!(client.state(), RfbState::Failed);
    let mut expected = BANNER.to_vec();
    expected.push(2);
    expected.extend_from_slice(&VNC_RESPONSE);
    expect_outgoing(&mut client, &expected);
    assert_eq!(client.push_bytes(b"\x00").unwrap_err(), error);
    assert_eq!(client.push_bytes(&[]).unwrap_err(), error);

    let mut empty_reason = BANNER.to_vec();
    empty_reason.extend_from_slice(&security_list(&[2]));
    empty_reason.extend_from_slice(&VNC_CHALLENGE);
    empty_reason.extend_from_slice(&1u32.to_be_bytes());
    empty_reason.extend_from_slice(&0u32.to_be_bytes());
    let (mut client, _) = new_client(test_config(Some("reims123"), true));
    assert_eq!(
        client.push_bytes(&empty_reason).unwrap_err(),
        RfbError::AuthFailed(Some(String::new()))
    );

    let mut too_long = BANNER.to_vec();
    too_long.extend_from_slice(&security_list(&[2]));
    too_long.extend_from_slice(&VNC_CHALLENGE);
    too_long.extend_from_slice(&1u32.to_be_bytes());
    too_long.extend_from_slice(&4097u32.to_be_bytes());
    let (mut client, _) = new_client(test_config(Some("reims123"), true));
    assert_eq!(
        client.push_bytes(&too_long).unwrap_err(),
        RfbError::Limit("security failure reason")
    );
}

#[test]
fn none_auth_result_failure_carries_reason() {
    let reason = b"denied";
    let mut bytes = BANNER.to_vec();
    bytes.extend_from_slice(&security_list(&[1]));
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&u32::try_from(reason.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(reason);
    let (mut client, _) = new_client(test_config(None, true));
    let error = client.push_bytes(&bytes).unwrap_err();
    assert_eq!(error, RfbError::AuthFailed(Some("denied".to_owned())));
    let mut expected = BANNER.to_vec();
    expected.push(1);
    expect_outgoing(&mut client, &expected);
}

fn banner_array(bytes: &[u8]) -> [u8; 12] {
    let mut array = [0u8; 12];
    array.copy_from_slice(bytes);
    array
}

#[test]
fn banner_validation_variants() {
    for banner in [
        &b"RFB 003.008\n"[..],
        &b"RFB 003.009\n"[..],
        &b"RFB 003.889\n"[..],
    ] {
        let (mut client, _) = new_client(test_config(None, true));
        let events = feed_ok(&mut client, banner);
        assert!(events.is_empty());
        assert_eq!(client.state(), RfbState::AwaitSecurityTypes);
        assert_eq!(client.poll_outgoing(), BANNER);
    }
    for banner in [
        &b"RFB 004.008\n"[..],
        &b"RFB 003.007\n"[..],
        &b"RFB 003.8  \n"[..],
        &b"RFB 003.008\r"[..],
        &b"XFB 003.008\n"[..],
    ] {
        let (mut client, _) = new_client(test_config(None, true));
        let error = client.push_bytes(banner).unwrap_err();
        assert_eq!(
            error,
            RfbError::UnsupportedVersion(banner_array(banner)),
            "banner={banner:?}"
        );
        assert_eq!(client.state(), RfbState::Failed);
        assert!(client.poll_outgoing().is_empty());
    }

    let (mut client, _) = new_client(test_config(None, true));
    assert!(client.push_bytes(b"RFB 003.").unwrap().is_empty());
    assert_eq!(client.state(), RfbState::AwaitVersion);
    assert!(client.poll_outgoing().is_empty());
    assert!(client.push_bytes(b"008\n").unwrap().is_empty());
    assert_eq!(client.state(), RfbState::AwaitSecurityTypes);
    expect_outgoing(&mut client, BANNER);
}

fn raw_server_init(
    width: u16,
    height: u16,
    format: &[u8; 16],
    name_len: u32,
    name: &[u8],
) -> Vec<u8> {
    let mut out = BANNER.to_vec();
    out.extend_from_slice(&security_list(&[1]));
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(format);
    out.extend_from_slice(&name_len.to_be_bytes());
    out.extend_from_slice(name);
    out
}

#[test]
fn server_init_validates_limits_and_ignores_server_format() {
    let (mut client, frame) = new_client(test_config(None, true));
    let events = feed_ok(&mut client, &raw_server_init(8, 6, &[0xFF; 16], 0, b""));
    assert_eq!(events, vec![ready_event(8, 6, "")]);
    assert_eq!(client.dimensions(), (8, 6));
    assert_eq!(lock_frame(&frame).dims(), (8, 6));
    let mut expected = prefix_none();
    expected.extend_from_slice(&fur(false, 8, 6));
    expect_outgoing(&mut client, &expected);

    let (mut client, _) = new_client(test_config(None, true));
    let mut bytes = BANNER.to_vec();
    bytes.extend_from_slice(&security_list(&[1]));
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(&64u16.to_be_bytes());
    bytes.extend_from_slice(&48u16.to_be_bytes());
    bytes.extend_from_slice(&PIXEL_FORMAT_BGRX);
    bytes.extend_from_slice(&5000u32.to_be_bytes());
    let error = client.push_bytes(&bytes).unwrap_err();
    assert_eq!(error, RfbError::ServerNameTooLong(5000));

    for (width, height, expected) in [
        (
            0u16,
            48u16,
            RfbError::FramebufferTooLarge {
                width: 0,
                height: 48,
            },
        ),
        (
            64,
            0,
            RfbError::FramebufferTooLarge {
                width: 64,
                height: 0,
            },
        ),
        (
            5121,
            48,
            RfbError::FramebufferTooLarge {
                width: 5121,
                height: 48,
            },
        ),
        (
            64,
            2161,
            RfbError::FramebufferTooLarge {
                width: 64,
                height: 2161,
            },
        ),
    ] {
        let (mut client, frame) = new_client(test_config(None, true));
        let error = client
            .push_bytes(&raw_server_init(width, height, &PIXEL_FORMAT_BGRX, 0, b""))
            .unwrap_err();
        assert_eq!(error, expected);
        assert_eq!(lock_frame(&frame).dims(), (0, 0));
    }

    let mut config = test_config(None, false);
    config.limits.max_width = 32;
    config.limits.max_height = 24;
    config.limits.max_server_name = 4;
    let (mut client, _) = new_client(config.clone());
    assert_eq!(
        client
            .push_bytes(&raw_server_init(33, 24, &PIXEL_FORMAT_BGRX, 0, b""))
            .unwrap_err(),
        RfbError::FramebufferTooLarge {
            width: 33,
            height: 24
        }
    );
    let (mut client, _) = new_client(config.clone());
    assert_eq!(
        client
            .push_bytes(&raw_server_init(32, 25, &PIXEL_FORMAT_BGRX, 0, b""))
            .unwrap_err(),
        RfbError::FramebufferTooLarge {
            width: 32,
            height: 25
        }
    );
    let (mut client, _) = new_client(config.clone());
    assert_eq!(
        client
            .push_bytes(&raw_server_init(32, 24, &PIXEL_FORMAT_BGRX, 5, b"12345"))
            .unwrap_err(),
        RfbError::ServerNameTooLong(5)
    );
    let (mut client, _) = new_client(config);
    let events = feed_ok(
        &mut client,
        &raw_server_init(32, 24, &PIXEL_FORMAT_BGRX, 4, b"1234"),
    );
    assert_eq!(events, vec![ready_event(32, 24, "1234")]);

    let mut config = test_config(None, false);
    config.limits.max_width = 6000;
    let (mut client, _) = new_client(config);
    assert_eq!(
        client
            .push_bytes(&raw_server_init(5121, 16, &PIXEL_FORMAT_BGRX, 0, b""))
            .unwrap_err(),
        RfbError::FramebufferTooLarge {
            width: 5121,
            height: 16
        }
    );
}

#[test]
fn terminal_error_is_sticky_and_empty_input_is_noop() {
    let (mut client, _) = new_client(test_config(None, true));
    assert!(client.push_bytes(&[]).unwrap().is_empty());
    let error = client.push_bytes(b"XFB 003.008\n").unwrap_err();
    assert_eq!(
        error,
        RfbError::UnsupportedVersion(banner_array(b"XFB 003.008\n"))
    );
    assert_eq!(client.state(), RfbState::Failed);
    assert_eq!(client.push_bytes(BANNER).unwrap_err(), error);
    assert_eq!(client.push_bytes(&[]).unwrap_err(), error);
    assert!(client.poll_outgoing().is_empty());
}

#[test]
fn split_handshake_matches_whole_feed() {
    let bytes = handshake_vnc(32, 24, b"VNC");
    let (mut whole, whole_frame) = new_client(test_config(Some("reims123"), true));
    let whole_events = feed_ok(&mut whole, &bytes);
    let whole_outgoing = whole.poll_outgoing();
    for split in 0..=bytes.len() {
        let (mut client, frame) = new_client(test_config(Some("reims123"), true));
        let mut events = feed_ok(&mut client, &bytes[..split]);
        events.extend(feed_ok(&mut client, &bytes[split..]));
        assert_eq!(events, whole_events, "split={split}");
        assert_eq!(client.poll_outgoing(), whole_outgoing, "split={split}");
        assert_eq!(client.state(), RfbState::Normal, "split={split}");
        assert_eq!(
            lock_frame(&frame).dims(),
            lock_frame(&whole_frame).dims(),
            "split={split}"
        );
    }
}
