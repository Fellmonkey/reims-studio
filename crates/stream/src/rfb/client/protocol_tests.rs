use super::test_support::*;
use crate::damage::MAX_DAMAGE_RECTS;
use crate::rfb::{ENCODINGS, RfbError, RfbEvent};
use crate::types::{FrameBuffer, Rect};

fn region_bounds(region: &crate::damage::DamageRegion) -> Rect {
    let mut bounds = Rect::EMPTY;
    for &rect in region.rects() {
        bounds = bounds.union_bounds(rect);
    }
    bounds
}

fn expect_frame(width: u16, height: u16, writes: &[(u16, u16, u16, u16, &[u8])]) -> FrameBuffer {
    let mut frame = FrameBuffer::new(width, height);
    let stride = usize::try_from(frame.stride()).unwrap();
    for &(x, y, w, h, pixels) in writes {
        let row_bytes = usize::from(w) * 4;
        for row in 0..usize::from(h) {
            let dst = (usize::from(y) + row) * stride + usize::from(x) * 4;
            let src = row * row_bytes;
            frame.pixels_mut()[dst..dst + row_bytes].copy_from_slice(&pixels[src..src + row_bytes]);
        }
    }
    frame
}

#[test]
fn raw_rects_stream_into_frame_and_emit_damage() {
    let (mut client, frame) = ready_client(8, 6);
    let pixels_a: Vec<u8> = (0..24u8).collect();
    let pixels_b: Vec<u8> = (100..116u8).collect();
    let rect_a = raw_rect_pixels(1, 1, 3, 2, &pixels_a);
    let rect_b = raw_rect_pixels(2, 2, 2, 2, &pixels_b);
    let update = fb_update(&[&rect_a, &rect_b]);
    let events = feed_in_chunks(&mut client, &update, 1);
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(!full);
            assert_eq!(region_bounds(region), Rect::new(1, 1, 3, 3));
            assert!(region.contains_point(1, 1));
            assert!(region.contains_point(3, 3));
            assert!(!region.contains_point(0, 0));
        }
        other => panic!("unexpected event {other:?}"),
    }
    let expected = expect_frame(8, 6, &[(1, 1, 3, 2, &pixels_a), (2, 2, 2, 2, &pixels_b)]);
    assert_eq!(*lock_frame(&frame), expected);
    assert_eq!(client.poll_outgoing(), fur(true, 8, 6));
    assert!(client.awaiting_update());
}

#[test]
fn raw_rect_streams_partial_rows_and_validates_bounds() {
    let (mut client, frame) = ready_client(8, 6);
    let pixels: Vec<u8> = (0..32u8).collect();
    let rect = raw_rect_pixels(4, 4, 4, 2, &pixels);
    let update = fb_update(&[&rect]);
    let cut = update.len() - 1;
    let events = feed_ok(&mut client, &update[..cut]);
    assert!(events.is_empty());
    let offset = (4 * 8 + 4) * 4;
    assert_eq!(lock_frame(&frame).pixels()[offset..offset + 4], pixels[..4]);
    let events = feed_ok(&mut client, &update[cut..]);
    assert_eq!(events.len(), 1);
    let last = pixels.len() - 4;
    let last_offset = (5 * 8 + 7) * 4;
    assert_eq!(
        lock_frame(&frame).pixels()[last_offset..last_offset + 4],
        pixels[last..]
    );

    for (x, y, w, h) in [
        (0u16, 0u16, 0u16, 4u16),
        (0, 0, 4, 0),
        (5, 0, 4, 2),
        (0, 5, 2, 2),
        (65_535, 0, 2, 2),
        (0, 0, 9, 1),
    ] {
        let (mut client, _) = ready_client(8, 6);
        let header = rect_header(x, y, w, h, 0);
        let bytes = fb_update(&[&header]);
        assert_eq!(
            client.push_bytes(&bytes).unwrap_err(),
            RfbError::InvalidRect { x, y, w, h }
        );
    }
}

#[test]
fn desktop_size_resizes_and_resets_frame() {
    let (mut client, frame) = ready_client(8, 6);
    let raw = raw_rect_solid(0, 0, 8, 6, 0xAB);
    let events = feed_ok(&mut client, &fb_update(&[&raw]));
    assert!(matches!(&events[0], RfbEvent::Damage { full: false, .. }));
    assert_eq!(client.poll_outgoing(), fur(true, 8, 6));

    let resize = desktop_size_rect(4, 3);
    let events = feed_ok(&mut client, &fb_update(&[&resize]));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(full);
            assert_eq!(region.rects(), &[Rect::new(0, 0, 4, 3)]);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(client.dimensions(), (4, 3));
    {
        let shared = lock_frame(&frame);
        assert_eq!(shared.dims(), (4, 3));
        assert!(shared.pixels().iter().all(|&byte| byte == 0));
    }
    assert_eq!(client.poll_outgoing(), fur(true, 4, 3));

    let resize = desktop_size_rect(4, 3);
    let events = feed_ok(&mut client, &fb_update(&[&resize]));
    assert!(matches!(&events[0], RfbEvent::Damage { full: true, .. }));
    assert_eq!(client.poll_outgoing(), fur(true, 4, 3));

    let resize = desktop_size_rect(2, 2);
    let patch_pixels = vec![9u8; 16];
    let patch = raw_rect_pixels(0, 0, 2, 2, &patch_pixels);
    let events = feed_ok(&mut client, &fb_update(&[&resize, &patch]));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(full);
            assert_eq!(region.rects(), &[Rect::new(0, 0, 2, 2)]);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(
        *lock_frame(&frame),
        expect_frame(2, 2, &[(0, 0, 2, 2, &patch_pixels)])
    );
}

#[test]
fn desktop_size_validation_errors() {
    let (mut client, _) = ready_client(8, 6);
    for (x, y, w, h) in [(0u16, 0u16, 0u16, 3u16), (0, 0, 4, 0), (7, 9, 0, 3)] {
        let (mut client, _) = ready_client(8, 6);
        let rect = rect_header(x, y, w, h, -223);
        assert_eq!(
            client.push_bytes(&fb_update(&[&rect])).unwrap_err(),
            RfbError::InvalidRect { x, y, w, h }
        );
    }
    let rect = desktop_size_rect(6000, 3);
    assert_eq!(
        client.push_bytes(&fb_update(&[&rect])).unwrap_err(),
        RfbError::FramebufferTooLarge {
            width: 6000,
            height: 3
        }
    );

    let mut config = test_config(None, true);
    config.limits.max_width = 4;
    config.limits.max_height = 4;
    let (mut client, _) = new_client(config);
    feed_ok(&mut client, &handshake_none(4, 4, b"F"));
    let _ = client.poll_outgoing();
    let rect = desktop_size_rect(5, 4);
    assert_eq!(
        client.push_bytes(&fb_update(&[&rect])).unwrap_err(),
        RfbError::FramebufferTooLarge {
            width: 5,
            height: 4
        }
    );
}

#[test]
fn raw_then_desktop_size_in_one_update_keeps_full_damage() {
    let (mut client, frame) = ready_client(8, 6);
    let raw = raw_rect_solid(0, 0, 2, 2, 0x77);
    let resize = desktop_size_rect(4, 3);
    let events = feed_ok(&mut client, &fb_update(&[&raw, &resize]));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(full);
            assert_eq!(region.rects(), &[Rect::new(0, 0, 4, 3)]);
        }
        other => panic!("unexpected event {other:?}"),
    }
    let shared = lock_frame(&frame);
    assert_eq!(shared.dims(), (4, 3));
    assert!(shared.pixels().iter().all(|&byte| byte == 0));
}

#[test]
fn extended_desktop_size_applies_status_zero_and_tracks_layout() {
    let (mut client, frame) = ready_client(8, 6);
    let rect = ext_desktop_size_rect(0, 0, 6, 5, &[(7, 0, 0, 6, 5, 1)]);
    let update = fb_update(&[&rect]);
    let events = feed_in_chunks(&mut client, &update, 1);
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(full);
            assert_eq!(region.rects(), &[Rect::new(0, 0, 6, 5)]);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(client.dimensions(), (6, 5));
    assert_eq!(lock_frame(&frame).dims(), (6, 5));
    assert!(!client.multi_screen);
    assert_eq!(client.screens.len(), 1);
    assert_eq!(client.screens[0].id, 7);
    assert_eq!(client.screens[0].flags, 1);
    assert_eq!(client.poll_outgoing(), fur(true, 6, 5));
}

#[test]
fn extended_desktop_size_status_nonzero_keeps_size() {
    let (mut client, frame) = ready_client(8, 6);
    let rect = ext_desktop_size_rect(1, 1, 6, 5, &[(1, 0, 0, 6, 5, 0)]);
    let events = feed_ok(&mut client, &fb_update(&[&rect]));
    assert!(events.is_empty());
    assert_eq!(client.dimensions(), (8, 6));
    assert_eq!(lock_frame(&frame).dims(), (8, 6));
    assert!(client.screens.is_empty());
    assert!(!client.multi_screen);
    assert_eq!(client.poll_outgoing(), fur(true, 8, 6));
    let events = feed_ok(&mut client, &[2]);
    assert_eq!(events, vec![RfbEvent::Bell]);
}

#[test]
fn extended_desktop_size_multi_screen_and_payload_validation() {
    let (mut client, frame) = ready_client(8, 6);
    let rect = ext_desktop_size_rect(0, 0, 10, 8, &[(1, 0, 0, 5, 8, 0), (2, 5, 0, 5, 8, 0)]);
    let events = feed_ok(&mut client, &fb_update(&[&rect]));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(full);
            assert_eq!(region.rects(), &[Rect::new(0, 0, 10, 8)]);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(client.dimensions(), (10, 8));
    assert_eq!(lock_frame(&frame).dims(), (10, 8));
    assert!(client.multi_screen);
    assert_eq!(client.screens.len(), 2);
    assert_eq!(client.screens[1].id, 2);
    assert_eq!(client.screens[1].x, 5);

    let bad_cases: Vec<(Vec<u8>, &'static str)> = vec![
        (
            fb_update(&[&ext_desktop_size_rect(0, 0, 8, 6, &[])]),
            "zero_screens",
        ),
        (
            fb_update(&[&ext_desktop_size_rect(0, 0, 8, 6, &[(1, 0, 0, 9, 6, 0)])]),
            "screen_bounds",
        ),
        (
            fb_update(&[&ext_desktop_size_rect(0, 0, 8, 6, &[(1, 0, 5, 8, 2, 0)])]),
            "screen_bounds",
        ),
        (
            fb_update(&[&ext_desktop_size_rect(0, 0, 8, 6, &[(1, 0, 0, 0, 6, 0)])]),
            "screen_bounds",
        ),
        (
            fb_update(&[&ext_desktop_size_rect(
                0,
                0,
                8,
                6,
                &[(1, 0, 0, 4, 3, 0), (1, 4, 0, 4, 3, 0)],
            )]),
            "duplicate_screen_id",
        ),
        (
            {
                let mut out = rect_header(0, 0, 8, 6, -308).to_vec();
                out.push(9);
                fb_update(&[&out])
            },
            "too_many_screens",
        ),
        (
            fb_update(&[&ext_desktop_size_rect(0, 1, 8, 6, &[(1, 0, 0, 9, 6, 0)])]),
            "screen_bounds",
        ),
    ];
    for (bytes, detail) in bad_cases {
        let (mut client, _) = ready_client(8, 6);
        let error = client.push_bytes(&bytes).unwrap_err();
        assert_eq!(error, RfbError::BadScreenLayout(detail));
    }
}

#[test]
fn colourmap_is_skipped_and_bell_emits() {
    let (mut client, _) = ready_client(8, 6);
    let mut colourmap = vec![1u8, 0];
    colourmap.extend_from_slice(&0u16.to_be_bytes());
    colourmap.extend_from_slice(&256u16.to_be_bytes());
    colourmap.extend(std::iter::repeat_n(0xABu8, 256 * 6));
    let events = feed_in_chunks(&mut client, &colourmap, 7);
    assert!(events.is_empty());
    assert!(client.poll_outgoing().is_empty());
    let events = feed_ok(&mut client, &[2]);
    assert_eq!(events, vec![RfbEvent::Bell]);

    let mut zero = vec![1u8, 0];
    zero.extend_from_slice(&0u16.to_be_bytes());
    zero.extend_from_slice(&0u16.to_be_bytes());
    zero.push(2);
    let (mut client, _) = ready_client(8, 6);
    assert_eq!(feed_ok(&mut client, &zero), vec![RfbEvent::Bell]);

    let mut too_many = vec![1u8, 0];
    too_many.extend_from_slice(&0u16.to_be_bytes());
    too_many.extend_from_slice(&257u16.to_be_bytes());
    let (mut client, _) = ready_client(8, 6);
    assert_eq!(
        client.push_bytes(&too_many).unwrap_err(),
        RfbError::Limit("colourmap entries")
    );
}

#[test]
fn cut_text_decodes_latin1_and_streams_oversize_payloads() {
    let (mut client, _) = ready_client(8, 6);
    let mut msg = vec![3u8, 0, 0, 0];
    msg.extend_from_slice(&4u32.to_be_bytes());
    msg.extend_from_slice(&[0x00, 0x41, 0xE9, 0xFF]);
    let events = feed_in_chunks(&mut client, &msg, 1);
    assert_eq!(
        events,
        vec![RfbEvent::CutText("\u{0}A\u{e9}\u{ff}".to_owned())]
    );

    let (mut client, _) = ready_client(8, 6);
    let mut empty = vec![3u8, 0, 0, 0];
    empty.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!(
        feed_ok(&mut client, &empty),
        vec![RfbEvent::CutText(String::new())]
    );

    let mut config = test_config(None, true);
    config.limits.max_cut_text_bytes = 3;
    let (mut client, _) = new_client(config);
    feed_ok(&mut client, &handshake_none(8, 6, b"F"));
    let _ = client.poll_outgoing();
    let mut short = vec![3u8, 0, 0, 0];
    short.extend_from_slice(&3u32.to_be_bytes());
    short.extend_from_slice(b"abc");
    assert_eq!(
        feed_ok(&mut client, &short),
        vec![RfbEvent::CutText("abc".to_owned())]
    );
    let mut long = vec![3u8, 0, 0, 0];
    long.extend_from_slice(&4u32.to_be_bytes());
    long.extend_from_slice(b"abcd");
    long.push(2);
    let events = feed_in_chunks(&mut client, &long, 2);
    assert_eq!(events, vec![RfbEvent::Bell]);

    let (mut client, _) = ready_client(8, 6);
    let mut header = vec![3u8, 0, 0, 0];
    header.extend_from_slice(&100_000u32.to_be_bytes());
    header.extend(std::iter::repeat_n(b'A', 10));
    assert!(feed_ok(&mut client, &header).is_empty());
    let mut rest = vec![b'A'; 99_990];
    rest.push(2);
    assert_eq!(feed_ok(&mut client, &rest), vec![RfbEvent::Bell]);
}

#[test]
fn unknown_message_and_encoding_errors() {
    for message_type in [4u8, 9, 255] {
        let (mut client, _) = ready_client(8, 6);
        assert_eq!(
            client.push_bytes(&[message_type]).unwrap_err(),
            RfbError::UnsupportedServerMessage(message_type)
        );
    }
    for encoding in [-240i32, 5, i32::MIN] {
        let (mut client, _) = ready_client(8, 6);
        let header = rect_header(0, 0, 2, 2, encoding);
        assert_eq!(
            client.push_bytes(&fb_update(&[&header])).unwrap_err(),
            RfbError::UnsupportedEncoding(encoding)
        );
    }
}

#[test]
fn too_many_rects_and_zero_rect_updates() {
    let (mut client, _) = ready_client(8, 6);
    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    assert_eq!(client.poll_outgoing(), fur(true, 8, 6));
    assert!(client.awaiting_update());

    let (mut client, _) = ready_client(8, 6);
    let mut update = vec![0u8, 0];
    update.extend_from_slice(&16385u16.to_be_bytes());
    assert_eq!(
        client.push_bytes(&update).unwrap_err(),
        RfbError::TooManyRects(16385)
    );

    let mut config = test_config(None, true);
    config.limits.max_rects_per_update = 2;
    let (mut client, _) = new_client(config);
    feed_ok(&mut client, &handshake_none(8, 6, b"F"));
    let _ = client.poll_outgoing();
    let mut three = vec![0u8, 0];
    three.extend_from_slice(&3u16.to_be_bytes());
    assert_eq!(
        client.push_bytes(&three).unwrap_err(),
        RfbError::TooManyRects(3)
    );

    let mut config = test_config(None, true);
    config.limits.max_rects_per_update = 32768;
    let (mut client, _) = new_client(config);
    feed_ok(&mut client, &handshake_none(8, 6, b"F"));
    let _ = client.poll_outgoing();
    let mut too_many = vec![0u8, 0];
    too_many.extend_from_slice(&16385u16.to_be_bytes());
    assert_eq!(
        client.push_bytes(&too_many).unwrap_err(),
        RfbError::TooManyRects(16385)
    );

    let mut at_cap = vec![0u8, 0];
    at_cap.extend_from_slice(&16384u16.to_be_bytes());
    let (mut client, _) = ready_client(8, 6);
    assert!(client.push_bytes(&at_cap).unwrap().is_empty());
}

#[test]
fn thousands_of_raw_rects_parse_into_one_update() {
    let (mut client, frame) = ready_client(64, 64);
    let mut rects = Vec::with_capacity(4000);
    for index in 0..4000u16 {
        let x = index % 64;
        let y = index / 64;
        let fill = u8::try_from(index % 251).unwrap();
        rects.push(raw_rect_solid(x, y, 1, 1, fill));
    }
    let refs: Vec<&[u8]> = rects.iter().map(Vec::as_slice).collect();
    let events = feed_ok(&mut client, &fb_update(&refs));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(!full);
            assert!(!region.is_empty());
            assert!(region.len() <= MAX_DAMAGE_RECTS);
            assert!(region.contains_point(0, 0));
            assert!(region.contains_point(31, 62));
        }
        other => panic!("unexpected event {other:?}"),
    }
    let shared = lock_frame(&frame);
    assert_eq!(shared.dims(), (64, 64));
    for index in 0..4000u16 {
        let x = usize::from(index % 64);
        let y = usize::from(index / 64);
        let fill = u8::try_from(index % 251).unwrap();
        let offset = (y * 64 + x) * 4;
        assert!(
            shared.pixels()[offset..offset + 4]
                .iter()
                .all(|&byte| byte == fill),
            "pixel {index}"
        );
    }
    drop(shared);
    assert_eq!(client.poll_outgoing(), fur(true, 64, 64));
}

#[test]
fn empty_update_with_requests_disabled_sends_nothing() {
    let (mut client, _) = new_client(test_config(None, false));
    feed_ok(&mut client, &handshake_none(8, 6, b"F"));
    let _ = client.poll_outgoing();
    assert!(feed_ok(&mut client, &fb_update(&[])).is_empty());
    assert!(!client.awaiting_update());
    assert!(client.poll_outgoing().is_empty());
}

#[test]
fn frame_seq_increments_once_per_damage_update_and_shares_across_rects() {
    let (mut client, _) = ready_client(8, 6);
    assert_eq!(client.frame_seq(), 0);

    let first = fb_update(&[
        &raw_rect_solid(0, 0, 2, 2, 0x11),
        &raw_rect_solid(2, 2, 2, 2, 0x22),
    ]);
    let events = feed_in_chunks(&mut client, &first, 1);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        RfbEvent::Damage {
            full: false,
            frame_seq: 1,
            ..
        }
    ));
    assert_eq!(client.frame_seq(), 1);

    let second = fb_update(&[
        &raw_rect_solid(0, 0, 1, 1, 0x33),
        &raw_rect_solid(1, 1, 1, 1, 0x44),
        &raw_rect_solid(2, 2, 1, 1, 0x55),
    ]);
    let events = feed_ok(&mut client, &second);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        RfbEvent::Damage {
            full: false,
            frame_seq: 2,
            ..
        }
    ));
    assert_eq!(client.frame_seq(), 2);
}

#[test]
fn frame_seq_unchanged_by_non_damage_updates() {
    let (mut client, _) = ready_client(8, 6);
    let events = feed_ok(
        &mut client,
        &fb_update(&[&raw_rect_solid(0, 0, 2, 2, 0x11)]),
    );
    assert!(matches!(&events[0], RfbEvent::Damage { frame_seq: 1, .. }));

    let cursor = rich_cursor_rect(0, 0, 1, 1, &[1, 2, 3, 4], &[0x80]);
    let events = feed_ok(&mut client, &fb_update(&[&cursor]));
    assert!(matches!(&events[0], RfbEvent::Cursor(_)));
    assert_eq!(client.frame_seq(), 1);

    assert_eq!(feed_ok(&mut client, &[2]), vec![RfbEvent::Bell]);
    assert_eq!(client.frame_seq(), 1);

    let mut cut = vec![3u8, 0, 0, 0];
    cut.extend_from_slice(&2u32.to_be_bytes());
    cut.extend_from_slice(b"hi");
    assert_eq!(
        feed_ok(&mut client, &cut),
        vec![RfbEvent::CutText(String::from("hi"))]
    );
    assert_eq!(client.frame_seq(), 1);

    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    assert_eq!(client.frame_seq(), 1);

    let layout_only = ext_desktop_size_rect(1, 1, 6, 5, &[(1, 0, 0, 6, 5, 0)]);
    let events = feed_ok(&mut client, &fb_update(&[&layout_only]));
    assert!(events.is_empty());
    assert_eq!(client.frame_seq(), 1);

    let resize = desktop_size_rect(4, 3);
    let events = feed_ok(&mut client, &fb_update(&[&resize]));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage {
            full,
            frame_seq,
            region,
        } => {
            assert!(full);
            assert_eq!(*frame_seq, 1, "desktop size must not advance frame_seq");
            assert_eq!(region.rects(), &[Rect::new(0, 0, 4, 3)]);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(client.frame_seq(), 1);

    let events = feed_ok(
        &mut client,
        &fb_update(&[&raw_rect_solid(0, 0, 2, 2, 0x22)]),
    );
    assert!(matches!(&events[0], RfbEvent::Damage { frame_seq: 2, .. }));
    assert_eq!(client.frame_seq(), 2);
}

#[test]
fn frame_seq_resets_with_new_client_and_saturates() {
    let (mut first, _) = ready_client(8, 6);
    let raw = raw_rect_solid(0, 0, 2, 2, 0x11);
    assert!(matches!(
        &feed_ok(&mut first, &fb_update(&[&raw]))[0],
        RfbEvent::Damage { frame_seq: 1, .. }
    ));
    assert!(matches!(
        &feed_ok(&mut first, &fb_update(&[&raw]))[0],
        RfbEvent::Damage { frame_seq: 2, .. }
    ));
    assert_eq!(first.frame_seq(), 2);

    let (mut reconnected, _) = ready_client(8, 6);
    assert_eq!(reconnected.frame_seq(), 0);
    let events = feed_ok(&mut reconnected, &fb_update(&[&raw]));
    assert!(matches!(&events[0], RfbEvent::Damage { frame_seq: 1, .. }));

    let (mut saturated, _) = ready_client(8, 6);
    saturated.frame_seq = u64::MAX - 1;
    let events = feed_ok(&mut saturated, &fb_update(&[&raw]));
    assert!(matches!(
        &events[0],
        RfbEvent::Damage {
            frame_seq: u64::MAX,
            ..
        }
    ));
    let events = feed_ok(&mut saturated, &fb_update(&[&raw]));
    assert!(matches!(
        &events[0],
        RfbEvent::Damage {
            frame_seq: u64::MAX,
            ..
        }
    ));
    assert_eq!(saturated.frame_seq(), u64::MAX);
}

#[test]
fn many_raw_rects_keep_damage_region_bounded() {
    let (mut client, _) = ready_client(64, 64);
    let mut rects = Vec::new();
    for index in 0..40u16 {
        let x = (index % 8) * 8;
        let y = (index / 8) * 8;
        let fill = u8::try_from(index).unwrap();
        rects.push(raw_rect_solid(x, y, 1, 1, fill));
    }
    let refs: Vec<&[u8]> = rects.iter().map(Vec::as_slice).collect();
    let events = feed_ok(&mut client, &fb_update(&refs));
    assert_eq!(events.len(), 1);
    match &events[0] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(!full);
            assert!(region.len() <= MAX_DAMAGE_RECTS);
            for index in 0..40u16 {
                let x = i32::from((index % 8) * 8);
                let y = i32::from((index / 8) * 8);
                assert!(region.contains_point(x, y), "missing ({x},{y})");
            }
        }
        other => panic!("unexpected event {other:?}"),
    }
}

/// The RFB client must not advertise either clipboard extension: the
/// extended clipboard pseudo-encoding (0xC0A1E5CE) or the
/// ClipboardAvailability pseudo-encoding (-318). Advertising either would
/// opt the Stream connection into a second clipboard path beside the
/// launcher/guest-agent clipboard.
#[test]
fn advertised_encodings_exclude_clipboard_extensions() {
    const VNC_ENCODING_CLIPBOARD_EXT: i32 = -1_063_131_698; // 0xC0A1E5CE
    const VNC_ENCODING_CLIPBOARD_AVAILABILITY: i32 = -318;

    let (mut client, _) = new_client(test_config(None, false));
    let events = feed_ok(&mut client, &handshake_none(64, 48, b"F"));
    assert_eq!(events, vec![ready_event(64, 48, "F")]);
    let outgoing = client.poll_outgoing();
    assert_eq!(outgoing, prefix_none());

    let set_encodings_start = outgoing.len() - (4 + 4 * ENCODINGS.len());
    let set_encodings = &outgoing[set_encodings_start..];
    assert_eq!(set_encodings[0], 2, "SetEncodings message type");
    let count = usize::from(u16::from_be_bytes([set_encodings[2], set_encodings[3]]));
    assert_eq!(count, ENCODINGS.len());
    assert_eq!(set_encodings.len(), 4 + 4 * count);
    let advertised: Vec<i32> = set_encodings[4..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| i32::from_be_bytes(*bytes))
        .collect();
    assert_eq!(advertised.as_slice(), ENCODINGS.as_slice());
    for forbidden in [
        VNC_ENCODING_CLIPBOARD_EXT,
        VNC_ENCODING_CLIPBOARD_AVAILABILITY,
    ] {
        assert!(
            !advertised.contains(&forbidden),
            "SetEncodings must not advertise clipboard pseudo-encoding {forbidden}"
        );
        assert!(
            !ENCODINGS.contains(&forbidden),
            "client encoding list must not include clipboard pseudo-encoding {forbidden}"
        );
    }
}

/// The client never sends ClientCutText (message type 6): the handshake and
/// normal damage flow produce only SetPixelFormat/SetEncodings and
/// FramebufferUpdateRequest messages. This guards Stream against becoming a
/// second clipboard writer.
#[test]
fn client_never_sends_client_cut_text_during_connect_and_damage() {
    let (mut client, frame) = new_client(test_config(None, true));
    let events = feed_ok(&mut client, &handshake_none(16, 12, b"C"));
    assert_eq!(events, vec![ready_event(16, 12, "C")]);
    let connect_outgoing = client.poll_outgoing();
    let mut expected_connect = prefix_none();
    expected_connect.extend_from_slice(&fur(false, 16, 12));
    assert_eq!(connect_outgoing, expected_connect);
    assert_eq!(
        connect_outgoing[prefix_none().len()],
        3,
        "connect ends with only a FramebufferUpdateRequest, never ClientCutText"
    );

    let pixels = vec![0x5Au8; 4];
    let rect = raw_rect_pixels(0, 0, 1, 1, &pixels);
    let events = feed_ok(&mut client, &fb_update(&[&rect]));
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], RfbEvent::Damage { full: false, .. }));
    let outgoing = client.poll_outgoing();
    assert_eq!(outgoing, fur(true, 16, 12));
    assert_eq!(outgoing.first(), Some(&3), "only FramebufferUpdateRequest");
    assert_ne!(outgoing.first(), Some(&6), "never ClientCutText");

    let events = feed_ok(&mut client, &fb_update(&[]));
    assert!(events.is_empty());
    let outgoing = client.poll_outgoing();
    assert_eq!(outgoing, fur(true, 16, 12));
    assert_eq!(outgoing.first(), Some(&3), "only FramebufferUpdateRequest");
    assert_ne!(outgoing.first(), Some(&6), "never ClientCutText");
    assert_eq!(lock_frame(&frame).dims(), (16, 12));
}

/// Incoming ServerCutText stays an inbound notice only: it decodes to
/// `RfbEvent::CutText` and produces no outgoing RFB bytes (in particular no
/// ClientCutText reply and no host clipboard write from the stream crate).
#[test]
fn server_cut_text_surfaces_without_outgoing_or_clipboard_write() {
    let (mut client, frame) = ready_client(16, 12);
    let payload = b"guest clipboard";
    let mut message = vec![3u8, 0, 0, 0];
    message.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
    message.extend_from_slice(payload);
    let events = feed_in_chunks(&mut client, &message, 3);
    assert_eq!(
        events,
        vec![RfbEvent::CutText(String::from("guest clipboard"))]
    );
    assert!(
        client.poll_outgoing().is_empty(),
        "ServerCutText must not trigger a ClientCutText reply"
    );
    assert!(
        client.awaiting_update(),
        "ServerCutText leaves the pending update request untouched"
    );
    assert_eq!(lock_frame(&frame).dims(), (16, 12));

    let rect = raw_rect_solid(0, 0, 2, 1, 0x33);
    let events = feed_ok(&mut client, &fb_update(&[&rect]));
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], RfbEvent::Damage { full: false, .. }));
    let outgoing = client.poll_outgoing();
    assert_eq!(outgoing, fur(true, 16, 12));
    assert_eq!(outgoing.first(), Some(&3), "only FramebufferUpdateRequest");
    assert_ne!(outgoing.first(), Some(&6), "never ClientCutText");
}
