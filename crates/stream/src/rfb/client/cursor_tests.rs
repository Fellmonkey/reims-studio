use super::test_support::*;
use crate::damage::DamageRegion;
use crate::rfb::{RfbError, RfbEvent};
use crate::types::Rect;

fn damage_bounds(region: &DamageRegion) -> Rect {
    let mut bounds = Rect::EMPTY;
    for &rect in region.rects() {
        bounds = bounds.union_bounds(rect);
    }
    bounds
}

#[test]
fn rich_cursor_decodes_mask_msb_first_and_emits_cursor() {
    let (mut client, frame) = ready_client(8, 6);
    let mut bgrx = Vec::new();
    for index in 0..6u8 {
        bgrx.extend_from_slice(&[index, index + 10, index + 20, 0xEE]);
    }
    let mask = [0xA0, 0x20];
    let rect = rich_cursor_rect(2, 1, 3, 2, &bgrx, &mask);
    let events = feed_in_chunks(&mut client, &fb_update(&[&rect]), 1);
    let expected = RfbEvent::Cursor(crate::rfb::CursorImage {
        width: 3,
        height: 2,
        hotspot_x: 2,
        hotspot_y: 1,
        pixels: vec![
            20, 10, 0, 255, 21, 11, 1, 0, 22, 12, 2, 255, 23, 13, 3, 0, 24, 14, 4, 0, 25, 15, 5,
            255,
        ],
    });
    assert_eq!(events, vec![expected]);
    assert_eq!(client.cursor().map(|image| image.hotspot_x), Some(2));
    assert!(lock_frame(&frame).pixels().iter().all(|&byte| byte == 0));
    assert_eq!(client.poll_outgoing(), fur(true, 8, 6));

    let (mut client, _) = ready_client(8, 6);
    let wide_bgrx = vec![7u8; 9 * 4];
    let wide_mask = [0x80, 0x80];
    let rect = rich_cursor_rect(0, 0, 9, 1, &wide_bgrx, &wide_mask);
    let events = feed_ok(&mut client, &fb_update(&[&rect]));
    let RfbEvent::Cursor(image) = &events[0] else {
        panic!("unexpected event {:?}", events[0]);
    };
    assert_eq!(image.pixels[3], 255);
    assert_eq!(image.pixels[7], 0);
    assert_eq!(image.pixels[8 * 4 + 3], 255);
}

#[test]
fn alpha_cursor_decodes_straight_alpha_and_validates() {
    let (mut client, _) = ready_client(8, 6);
    let bgra = [
        10u8, 20, 30, 0, 40, 50, 60, 128, 70, 80, 90, 255, 1, 2, 3, 64,
    ];
    let rect = alpha_cursor_rect(1, 1, 2, 2, 0, &bgra);
    let events = feed_in_chunks(&mut client, &fb_update(&[&rect]), 3);
    let expected = RfbEvent::Cursor(crate::rfb::CursorImage {
        width: 2,
        height: 2,
        hotspot_x: 1,
        hotspot_y: 1,
        pixels: vec![30, 20, 10, 0, 60, 50, 40, 128, 90, 80, 70, 255, 3, 2, 1, 64],
    });
    assert_eq!(events, vec![expected]);
    assert_eq!(
        client.cursor(),
        Some(&crate::rfb::CursorImage {
            width: 2,
            height: 2,
            hotspot_x: 1,
            hotspot_y: 1,
            pixels: vec![30, 20, 10, 0, 60, 50, 40, 128, 90, 80, 70, 255, 3, 2, 1, 64,],
        })
    );

    for inner in [1i32, -1, i32::MAX] {
        let (mut client, _) = ready_client(8, 6);
        let rect = alpha_cursor_rect(0, 0, 2, 2, inner, &[0u8; 16]);
        assert_eq!(
            client.push_bytes(&fb_update(&[&rect])).unwrap_err(),
            RfbError::InvalidCursor("alpha inner encoding")
        );
    }
}

#[test]
fn cursor_size_and_hotspot_validation() {
    for (x, y, w, h, expected) in [
        (
            0u16,
            0u16,
            0u16,
            4u16,
            RfbError::CursorTooLarge {
                width: 0,
                height: 4,
            },
        ),
        (
            0,
            0,
            513,
            4,
            RfbError::CursorTooLarge {
                width: 513,
                height: 4,
            },
        ),
        (3, 0, 3, 2, RfbError::InvalidCursor("hotspot")),
        (0, 2, 3, 2, RfbError::InvalidCursor("hotspot")),
    ] {
        for encoding in [-239i32, -314] {
            let (mut client, _) = ready_client(8, 6);
            let header = rect_header(x, y, w, h, encoding);
            let error = client.push_bytes(&fb_update(&[&header])).unwrap_err();
            assert_eq!(error, expected, "encoding={encoding}");
        }
    }

    let mut config = test_config(None, true);
    config.limits.max_cursor_dim = 8;
    let (mut client, _) = new_client(config);
    feed_ok(&mut client, &handshake_none(8, 6, b"F"));
    let _ = client.poll_outgoing();
    let header = rect_header(0, 0, 9, 2, -239);
    assert_eq!(
        client.push_bytes(&fb_update(&[&header])).unwrap_err(),
        RfbError::CursorTooLarge {
            width: 9,
            height: 2
        }
    );

    let mut config = test_config(None, true);
    config.limits.max_cursor_dim = 1024;
    let (mut client, _) = new_client(config);
    feed_ok(&mut client, &handshake_none(8, 6, b"F"));
    let header = rect_header(0, 0, 513, 2, -239);
    assert_eq!(
        client.push_bytes(&fb_update(&[&header])).unwrap_err(),
        RfbError::CursorTooLarge {
            width: 513,
            height: 2
        }
    );
}

#[test]
fn cursor_and_damage_event_order_in_mixed_update() {
    let (mut client, _) = ready_client(8, 6);
    let raw = raw_rect_solid(2, 2, 1, 1, 0x55);
    let bgrx = [1u8, 2, 3, 4];
    let mask = [0x80];
    let cursor = rich_cursor_rect(0, 0, 1, 1, &bgrx, &mask);
    let events = feed_ok(&mut client, &fb_update(&[&raw, &cursor]));
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        RfbEvent::Cursor(crate::rfb::CursorImage {
            width: 1,
            height: 1,
            hotspot_x: 0,
            hotspot_y: 0,
            pixels: vec![3, 2, 1, 255],
        })
    );
    match &events[1] {
        RfbEvent::Damage { region, full, .. } => {
            assert!(!full);
            assert_eq!(damage_bounds(region), Rect::new(2, 2, 1, 1));
        }
        other => panic!("unexpected event {other:?}"),
    }
}
