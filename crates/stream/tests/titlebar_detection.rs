//! Traffic-light button cluster detection on synthetic master buffers.

use reims_stream::damage::DamageRegion;
use reims_stream::layout::{TrafficLights, detect_traffic_lights, titlebar_scan_rect};
use reims_stream::types::{FrameBuffer, Rect};

const RED: [u8; 4] = [86, 95, 255, 255];
const YELLOW: [u8; 4] = [46, 189, 255, 255];
const GREEN: [u8; 4] = [65, 205, 40, 255];
const GRAY: [u8; 4] = [170, 170, 170, 255];

fn master(width: u16, height: u16, background: [u8; 4]) -> FrameBuffer {
    let mut frame = FrameBuffer::new(width, height);
    let stride = usize::from(width) * 4;
    for row in 0..usize::from(height) {
        for col in 0..usize::from(width) {
            let offset = row * stride + col * 4;
            frame.pixels_mut()[offset..offset + 4].copy_from_slice(&background);
        }
    }
    frame
}

fn set_pixel(frame: &mut FrameBuffer, x: i32, y: i32, pixel: [u8; 4]) {
    let Ok(x) = u16::try_from(x) else {
        return;
    };
    let Ok(y) = u16::try_from(y) else {
        return;
    };
    let Some(offset) = frame.row_offset(x, y) else {
        return;
    };
    frame.pixels_mut()[offset..offset + 4].copy_from_slice(&pixel);
}

/// Draws a guest-point circle inside the `fb_rect` mapping of `visible`.
fn draw_circle(
    frame: &mut FrameBuffer,
    visible: Rect,
    fb_rect: Rect,
    center: (f64, f64),
    radius: f64,
    pixel: [u8; 4],
) {
    let scale_x = f64::from(visible.w) / f64::from(fb_rect.w);
    let scale_y = f64::from(visible.h) / f64::from(fb_rect.h);
    for py in fb_rect.y..fb_rect.bottom() {
        for px in fb_rect.x..fb_rect.right() {
            let local_x = (f64::from(px - fb_rect.x) + 0.5) * scale_x;
            let local_y = (f64::from(py - fb_rect.y) + 0.5) * scale_y;
            let dx = local_x - center.0;
            let dy = local_y - center.1;
            if dx * dx + dy * dy <= radius * radius {
                set_pixel(frame, px, py, pixel);
            }
        }
    }
}

fn draw_lights(
    frame: &mut FrameBuffer,
    visible: Rect,
    fb_rect: Rect,
    lights: TrafficLights,
    radius: f64,
    colors: [[u8; 4]; 3],
) {
    draw_circle(frame, visible, fb_rect, lights.close, radius, colors[0]);
    draw_circle(frame, visible, fb_rect, lights.minimize, radius, colors[1]);
    draw_circle(frame, visible, fb_rect, lights.zoom, radius, colors[2]);
}

fn inset_lights(dx: f64, dy: f64) -> TrafficLights {
    let standard = TrafficLights::STANDARD;
    TrafficLights {
        close: (standard.close.0 + dx, standard.close.1 + dy),
        minimize: (standard.minimize.0 + dx, standard.minimize.1 + dy),
        zoom: (standard.zoom.0 + dx, standard.zoom.1 + dy),
    }
}

fn assert_centers(actual: TrafficLights, expected: TrafficLights) {
    for (left, right) in [
        (actual.close, expected.close),
        (actual.minimize, expected.minimize),
        (actual.zoom, expected.zoom),
    ] {
        assert!(
            (left.0 - right.0).abs() <= 1.0 && (left.1 - right.1).abs() <= 1.0,
            "expected center near {right:?}, got {left:?}"
        );
    }
}

#[test]
fn detects_standard_and_inset_button_clusters_at_native_scale() {
    let visible = Rect::new(40, 30, 400, 300);
    let fb_rect = Rect::new(40, 30, 400, 300);
    let visible_region = DamageRegion::from_rect(fb_rect);
    let standard = TrafficLights::STANDARD;
    let mut frame = master(900, 700, [32, 32, 32, 255]);
    draw_lights(
        &mut frame,
        visible,
        fb_rect,
        standard,
        7.0,
        [RED, YELLOW, GREEN],
    );
    let detected =
        detect_traffic_lights(&frame, visible, fb_rect, &visible_region).expect("standard cluster");
    assert_centers(detected, standard);

    let inset = inset_lights(10.0, 10.0);
    let mut frame = master(900, 700, [32, 32, 32, 255]);
    draw_lights(
        &mut frame,
        visible,
        fb_rect,
        inset,
        7.0,
        [RED, YELLOW, GREEN],
    );
    let detected =
        detect_traffic_lights(&frame, visible, fb_rect, &visible_region).expect("inset cluster");
    assert_centers(detected, inset);
}

#[test]
fn detects_button_clusters_with_doubled_framebuffer_density() {
    let visible = Rect::new(12, 8, 300, 200);
    let fb_rect = Rect::new(24, 16, 600, 400);
    let visible_region = DamageRegion::from_rect(fb_rect);
    let lights = inset_lights(10.0, 10.0);
    let mut frame = master(900, 700, [32, 32, 32, 255]);
    draw_lights(
        &mut frame,
        visible,
        fb_rect,
        lights,
        7.0,
        [RED, YELLOW, GREEN],
    );
    let detected = detect_traffic_lights(&frame, visible, fb_rect, &visible_region)
        .expect("hi-density cluster");
    assert_centers(detected, lights);
}

#[test]
fn gray_buttons_or_missing_clusters_fall_back_to_none() {
    let visible = Rect::new(0, 0, 400, 300);
    let fb_rect = Rect::new(0, 0, 400, 300);
    let visible_region = DamageRegion::from_rect(fb_rect);
    let lights = TrafficLights::STANDARD;
    let mut frame = master(500, 400, [32, 32, 32, 255]);
    draw_lights(
        &mut frame,
        visible,
        fb_rect,
        lights,
        7.0,
        [GRAY, GRAY, GRAY],
    );
    assert_eq!(
        detect_traffic_lights(&frame, visible, fb_rect, &visible_region),
        None
    );
    let empty = master(500, 400, [32, 32, 32, 255]);
    assert_eq!(
        detect_traffic_lights(&empty, visible, fb_rect, &visible_region),
        None
    );
}

#[test]
fn covered_or_clipped_button_strip_is_not_detected() {
    let visible = Rect::new(0, 0, 400, 300);
    let fb_rect = Rect::new(20, 10, 400, 300);
    let lights = TrafficLights::STANDARD;
    let mut frame = master(500, 400, [32, 32, 32, 255]);
    draw_lights(
        &mut frame,
        visible,
        fb_rect,
        lights,
        7.0,
        [RED, YELLOW, GREEN],
    );
    let scan = titlebar_scan_rect(visible, fb_rect).expect("scan rect");
    assert_eq!(scan, Rect::new(20, 10, 110, 48));

    let full = DamageRegion::from_rect(fb_rect);
    assert!(detect_traffic_lights(&frame, visible, fb_rect, &full).is_some());

    // A window covering the button strip removes those pixels from the
    // visible region and must suppress detection.
    let covered = full.subtract(Rect::new(scan.x, scan.y, 60, scan.h));
    assert_eq!(
        detect_traffic_lights(&frame, visible, fb_rect, &covered),
        None
    );
    // The framebuffer itself clipping the rectangle is rejected too.
    let clipped_fb = Rect::new(490, 10, 100, 300);
    assert_eq!(
        detect_traffic_lights(&frame, visible, clipped_fb, &full),
        None
    );
    assert_eq!(titlebar_scan_rect(visible, Rect::EMPTY), None);
}
