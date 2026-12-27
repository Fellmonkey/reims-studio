//! Shared wire builders for the RFB client unit tests.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::rfb::{RfbClient, RfbConfig, RfbEvent, RfbLimits, SharedFrame};
use crate::types::FrameBuffer;

pub(super) const BANNER: &[u8; 12] = b"RFB 003.008\n";

pub(super) fn test_config(password: Option<&str>, requests_enabled: bool) -> RfbConfig {
    RfbConfig {
        password: password.map(str::to_owned),
        limits: RfbLimits::default(),
        requests_enabled,
        shared: true,
    }
}

pub(super) fn new_client(config: RfbConfig) -> (RfbClient, SharedFrame) {
    let frame: SharedFrame = Arc::new(Mutex::new(FrameBuffer::new(0, 0)));
    let client = RfbClient::new(config, Arc::clone(&frame));
    (client, frame)
}

pub(super) fn ready_client(width: u16, height: u16) -> (RfbClient, SharedFrame) {
    let (mut client, frame) = new_client(test_config(None, true));
    let events = feed_ok(&mut client, &handshake_none(width, height, b"F"));
    assert_eq!(events, vec![ready_event(width, height, "F")]);
    let _ = client.poll_outgoing();
    (client, frame)
}

pub(super) fn lock_frame(frame: &SharedFrame) -> MutexGuard<'_, FrameBuffer> {
    frame.lock().unwrap()
}

pub(super) fn security_list(types: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(types.len() + 1);
    out.push(u8::try_from(types.len()).unwrap());
    out.extend_from_slice(types);
    out
}

pub(super) fn server_init_parts(width: u16, height: u16, name: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&crate::rfb::PIXEL_FORMAT_BGRX);
    out.extend_from_slice(&u32::try_from(name.len()).unwrap().to_be_bytes());
    out.extend_from_slice(name);
    out
}

pub(super) fn handshake_prefix(types: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(BANNER);
    out.extend_from_slice(&security_list(types));
    out
}

pub(super) fn handshake_none(width: u16, height: u16, name: &[u8]) -> Vec<u8> {
    let mut out = handshake_prefix(&[1]);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&server_init_parts(width, height, name));
    out
}

pub(super) const VNC_CHALLENGE: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
];

pub(super) const VNC_RESPONSE: [u8; 16] = [
    0x46, 0x1B, 0x44, 0xF1, 0x20, 0x47, 0xD5, 0x11, 0x8C, 0xDA, 0x7F, 0x85, 0x6F, 0x93, 0x24, 0xEB,
];

pub(super) fn handshake_vnc(width: u16, height: u16, name: &[u8]) -> Vec<u8> {
    let mut out = handshake_prefix(&[2]);
    out.extend_from_slice(&VNC_CHALLENGE);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&server_init_parts(width, height, name));
    out
}

pub(super) fn rect_header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0..2].copy_from_slice(&x.to_be_bytes());
    out[2..4].copy_from_slice(&y.to_be_bytes());
    out[4..6].copy_from_slice(&w.to_be_bytes());
    out[6..8].copy_from_slice(&h.to_be_bytes());
    out[8..12].copy_from_slice(&encoding.to_be_bytes());
    out
}

pub(super) fn fb_update(rects: &[&[u8]]) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend_from_slice(&u16::try_from(rects.len()).unwrap().to_be_bytes());
    for rect in rects {
        out.extend_from_slice(rect);
    }
    out
}

pub(super) fn raw_rect_solid(x: u16, y: u16, w: u16, h: u16, fill: u8) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&rect_header(x, y, w, h, 0));
    let len = usize::from(w) * usize::from(h) * 4;
    out.extend(std::iter::repeat_n(fill, len));
    out
}

pub(super) fn raw_rect_pixels(x: u16, y: u16, w: u16, h: u16, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&rect_header(x, y, w, h, 0));
    out.extend_from_slice(pixels);
    out
}

pub(super) fn desktop_size_rect(w: u16, h: u16) -> [u8; 12] {
    rect_header(0, 0, w, h, -223)
}

pub(super) type ScreenSpec = (u32, u16, u16, u16, u16, u32);

pub(super) fn ext_desktop_size_rect(
    reason: u16,
    status: u16,
    w: u16,
    h: u16,
    screens: &[ScreenSpec],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&rect_header(reason, status, w, h, -308));
    out.push(u8::try_from(screens.len()).unwrap());
    out.extend_from_slice(&[0, 0, 0]);
    for &(id, sx, sy, sw, sh, flags) in screens {
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&sx.to_be_bytes());
        out.extend_from_slice(&sy.to_be_bytes());
        out.extend_from_slice(&sw.to_be_bytes());
        out.extend_from_slice(&sh.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
    }
    out
}

pub(super) fn rich_cursor_rect(
    hotspot_x: u16,
    hotspot_y: u16,
    w: u16,
    h: u16,
    bgrx: &[u8],
    mask: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&rect_header(hotspot_x, hotspot_y, w, h, -239));
    out.extend_from_slice(bgrx);
    out.extend_from_slice(mask);
    out
}

pub(super) fn alpha_cursor_rect(
    hotspot_x: u16,
    hotspot_y: u16,
    w: u16,
    h: u16,
    inner: i32,
    bgra: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&rect_header(hotspot_x, hotspot_y, w, h, -314));
    out.extend_from_slice(&inner.to_be_bytes());
    out.extend_from_slice(bgra);
    out
}

pub(super) fn fur(incremental: bool, w: u16, h: u16) -> [u8; 10] {
    let mut out = [0u8; 10];
    out[0] = 3;
    out[1] = u8::from(incremental);
    out[6..8].copy_from_slice(&w.to_be_bytes());
    out[8..10].copy_from_slice(&h.to_be_bytes());
    out
}

pub(super) fn client_prefix(security: u8, client_init: u8) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(BANNER);
    out.push(security);
    out.push(client_init);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&crate::rfb::PIXEL_FORMAT_BGRX);
    out.extend_from_slice(&[2, 0, 0, 5]);
    for encoding in crate::rfb::ENCODINGS {
        out.extend_from_slice(&encoding.to_be_bytes());
    }
    out
}

pub(super) fn prefix_none() -> Vec<u8> {
    client_prefix(1, 1)
}

pub(super) fn prefix_vnc() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(BANNER);
    out.push(2);
    out.extend_from_slice(&VNC_RESPONSE);
    out.push(1);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&crate::rfb::PIXEL_FORMAT_BGRX);
    out.extend_from_slice(&[2, 0, 0, 5]);
    for encoding in crate::rfb::ENCODINGS {
        out.extend_from_slice(&encoding.to_be_bytes());
    }
    out
}

pub(super) fn feed_ok(client: &mut RfbClient, bytes: &[u8]) -> Vec<RfbEvent> {
    client.push_bytes(bytes).unwrap()
}

pub(super) fn feed_in_chunks(client: &mut RfbClient, bytes: &[u8], chunk: usize) -> Vec<RfbEvent> {
    let mut events = Vec::new();
    for part in bytes.chunks(chunk.max(1)) {
        events.extend(client.push_bytes(part).unwrap());
    }
    events
}

pub(super) fn ready_event(width: u16, height: u16, name: &str) -> RfbEvent {
    RfbEvent::Ready {
        width,
        height,
        name: name.to_owned(),
    }
}
