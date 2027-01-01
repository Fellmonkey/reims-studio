//! Unit tests for the platform-neutral present helpers.

use std::sync::{Arc, Mutex};

use reims_stream::blit::{BlitOp, BlitSource, FrameSet, SurfaceBlits};
use reims_stream::input::HostKey;
use reims_stream::layout::{PlacementGeometry, WindowKey, WindowRole};
use reims_stream::rfb::CursorImage;
use reims_stream::types::{FrameBuffer, MAC_DESKTOP_SURFACE_ID, Rect, Size, StreamView};

use super::cursor::{cursor_color_bgra, cursor_dimensions, cursor_mask_bits};
use super::drop_target::{HostDragEvent, HostDragPhase};
use super::mapping::{
    app_user_model_id, dib_rect_to_client, dpi_for_scale, high_word_i16, host_key_from_vk,
    initial_title, logical_rect_to_physical, logical_to_physical, low_word, physical_to_logical,
    relaunch_command, sanitize_scale, split_lparam, wheel_notches,
};
use super::*;

fn presented() -> PresentedRect {
    PresentedRect {
        image_rect: Rect::new(0, 0, 900, 600),
        presented: Rect::new(100, 60, 900, 600),
    }
}

fn cursor(width: u16, height: u16, hotspot: (u16, u16), pixels: Vec<u8>) -> CursorImage {
    CursorImage {
        width,
        height,
        hotspot_x: hotspot.0,
        hotspot_y: hotspot.1,
        pixels,
    }
}

#[test]
fn map_pointer_maps_window_fraction_to_display_fraction() {
    let disp = Size { w: 1280, h: 800 };
    let (nx, ny, inside) = map_pointer(&presented(), disp, 450.0, 300.0);
    assert!(inside);
    assert!((nx - 550.0 / 1280.0).abs() < 1e-9);
    assert!((ny - 360.0 / 800.0).abs() < 1e-9);
}

#[test]
fn map_pointer_handles_letterbox_offsets_and_clamps() {
    let area = PresentedRect {
        image_rect: Rect::new(100, 50, 200, 100),
        presented: Rect::new(0, 0, 1000, 500),
    };
    let disp = Size { w: 1000, h: 500 };
    let (nx, ny, inside) = map_pointer(&area, disp, 200.0, 100.0);
    assert!(inside);
    assert!((nx - 0.5).abs() < 1e-9);
    assert!((ny - 0.5).abs() < 1e-9);
    let (nx, ny, inside) = map_pointer(&area, disp, 50.0, 10.0);
    assert!(!inside);
    assert_eq!((nx, ny), (0.0, 0.0));
    let (nx, ny, inside) = map_pointer(&area, disp, 5000.0, 5000.0);
    assert!(!inside);
    assert_eq!((nx, ny), (1.0, 1.0));
}

#[test]
fn map_pointer_rejects_degenerate_input() {
    let disp = Size { w: 1000, h: 500 };
    assert_eq!(
        map_pointer(&presented(), Size { w: 0, h: 500 }, 10.0, 10.0),
        (0.0, 0.0, false)
    );
    assert_eq!(
        map_pointer(&presented(), disp, f64::NAN, 10.0),
        (0.0, 0.0, false)
    );
    let empty = PresentedRect {
        image_rect: Rect::EMPTY,
        presented: Rect::new(0, 0, 10, 10),
    };
    assert_eq!(map_pointer(&empty, disp, 1.0, 1.0), (0.0, 0.0, false));
}

#[test]
fn drop_target_session_freezes_presented_and_tracks_offer() {
    let disp = Size { w: 1280, h: 800 };
    let mut session = DropTargetSession::begin(7, presented(), true);
    assert_eq!(session.surface(), 7);
    assert!(session.session() != 0);
    let enter = session.enter(disp, (450.0, 300.0), &[String::from("C:\\a.txt")], true);
    assert_eq!(enter.phase, HostDragPhase::Enter);
    assert_eq!(enter.paths, vec![String::from("C:\\a.txt")]);
    assert!(enter.is_valid());
    assert!(session.is_offered());
    let over = session.over(disp, (-10.0, 300.0));
    assert_eq!(over.phase, HostDragPhase::Over);
    assert!(!over.in_image);
    assert!(!session.is_offered());
    assert!(over.is_valid());
    let drop = session.drop(disp, (450.0, 300.0));
    assert_eq!(drop.phase, HostDragPhase::Drop);
    assert!(drop.is_valid());
    assert!(drop.paths.is_empty());
    assert!(!session.is_active());
}

#[test]
fn drop_target_session_leave_is_a_zero_point_and_reject_ends_session() {
    let disp = Size { w: 1280, h: 800 };
    let mut session = DropTargetSession::begin(1, presented(), false);
    let enter = session.enter(disp, (450.0, 300.0), &[String::from("x")], true);
    assert!(!session.is_offered(), "disabled target never offers");
    assert_eq!(enter.session, session.session());
    session.reject();
    assert!(!session.is_active());
    let leave = session.leave();
    assert_eq!(leave.phase, HostDragPhase::Leave);
    assert_eq!(
        (leave.norm_x, leave.norm_y, leave.in_image),
        (0.0, 0.0, false)
    );
    assert!(leave.paths.is_empty());
}

#[test]
fn host_drag_event_validation_checks_phase_and_coordinates() {
    let enter = HostDragEvent {
        session: 1,
        phase: HostDragPhase::Enter,
        display_index: 0,
        norm_x: 0.5,
        norm_y: 0.5,
        in_image: true,
        paths: vec![String::from("C:\\a")],
    };
    assert!(enter.is_valid());
    let mut broken = enter.clone();
    broken.paths.clear();
    assert!(!broken.is_valid());
    let mut broken = enter.clone();
    broken.norm_x = f64::NAN;
    assert!(!broken.is_valid());
    let over = HostDragEvent {
        phase: HostDragPhase::Over,
        paths: Vec::new(),
        ..enter.clone()
    };
    assert!(over.is_valid());
    let mut bad_over = over.clone();
    bad_over.paths.push(String::from("nope"));
    assert!(!bad_over.is_valid());
    let mut zero = over;
    zero.session = 0;
    assert!(!zero.is_valid());
}

#[test]
fn cursor_conversion_produces_bgra_and_padded_mask() {
    let image = cursor(
        2,
        2,
        (1, 1),
        vec![
            10, 20, 30, 255, // opaque
            40, 50, 60, 100, // translucent
            70, 80, 90, 128, // opaque threshold
            100, 110, 120, 127, // transparent threshold
        ],
    );
    assert_eq!(cursor_dimensions(&image), Some((2, 2)));
    let bgra = cursor_color_bgra(&image).expect("bgra");
    assert_eq!(&bgra[0..4], &[30, 20, 10, 255]);
    assert_eq!(&bgra[4..8], &[60, 50, 40, 100]);
    let mask = cursor_mask_bits(&image).expect("mask");
    // Row stride is two bytes: row 0 = 0b10 (first pixel opaque), row 1 = 0b10.
    assert_eq!(mask, vec![0b1000_0000, 0, 0b1000_0000, 0]);
}

#[test]
fn cursor_conversion_rejects_invalid_images_and_pads_wide_rows() {
    let bad_hotspot = cursor(2, 2, (2, 0), vec![0; 16]);
    assert_eq!(cursor_dimensions(&bad_hotspot), None);
    let bad_len = cursor(2, 2, (0, 0), vec![0; 15]);
    assert_eq!(cursor_dimensions(&bad_len), None);
    assert!(cursor_color_bgra(&bad_len).is_none());
    assert!(cursor_mask_bits(&bad_len).is_none());
    let mut pixels = Vec::new();
    for _ in 0..9 {
        pixels.extend_from_slice(&[1, 2, 3, 255]);
    }
    let wide = cursor(9, 1, (0, 0), pixels);
    let mask = cursor_mask_bits(&wide).expect("mask");
    // 9 bits need two bytes, the second holds bit 9 only (0x80).
    assert_eq!(mask, vec![0xFF, 0x80]);
}

#[test]
fn host_keys_map_letters_digits_modifiers_and_keypad() {
    assert_eq!(host_key_from_vk(0x41, false, None), Some(HostKey::A));
    assert_eq!(host_key_from_vk(0x5A, false, None), Some(HostKey::Z));
    assert_eq!(host_key_from_vk(0x39, false, None), Some(HostKey::Digit9));
    assert_eq!(host_key_from_vk(0x70, false, None), Some(HostKey::F1));
    assert_eq!(host_key_from_vk(0x83, false, None), Some(HostKey::F20));
    assert_eq!(
        host_key_from_vk(0x10, false, Some(0xA1)),
        Some(HostKey::ShiftRight)
    );
    assert_eq!(
        host_key_from_vk(0x10, false, None),
        Some(HostKey::ShiftLeft)
    );
    assert_eq!(
        host_key_from_vk(0x11, true, None),
        Some(HostKey::ControlRight)
    );
    assert_eq!(host_key_from_vk(0x12, false, None), Some(HostKey::AltLeft));
    assert_eq!(
        host_key_from_vk(0x5C, false, None),
        Some(HostKey::MetaRight)
    );
    assert_eq!(host_key_from_vk(0x0D, false, None), Some(HostKey::Enter));
    assert_eq!(
        host_key_from_vk(0x0D, true, None),
        Some(HostKey::NumpadEnter)
    );
    assert_eq!(host_key_from_vk(0x61, false, None), Some(HostKey::Numpad1));
    assert_eq!(host_key_from_vk(0x25, true, None), Some(HostKey::ArrowLeft));
    assert_eq!(host_key_from_vk(0x25, false, None), Some(HostKey::Numpad4));
    assert_eq!(
        host_key_from_vk(0xBA, false, None),
        Some(HostKey::Semicolon)
    );
    assert_eq!(
        host_key_from_vk(0xE2, false, None),
        Some(HostKey::IntlBackslash)
    );
    assert_eq!(host_key_from_vk(0xFF, false, None), None);
}

#[test]
fn identity_and_title_builders_are_stable() {
    assert_eq!(
        app_user_model_id("com.apple.Safari"),
        "ReimsStudio.App.com.apple.Safari"
    );
    let exe = std::path::Path::new("C:\\Program Files\\Reims Studio\\reims-studio.exe");
    assert_eq!(
        relaunch_command(exe, "com.apple.Safari"),
        "\"C:\\Program Files\\Reims Studio\\reims-studio.exe\" --launch-app com.apple.Safari"
    );
    assert_eq!(initial_title(MAC_DESKTOP_SURFACE_ID, "Finder"), "Mac mode");
    assert_eq!(initial_title(42, "Safari"), "Safari");
    assert_eq!(initial_title(42, "   "), "Reims Studio");
}

#[test]
fn geometry_helpers_round_logical_and_physical_coordinates() {
    assert_eq!(sanitize_scale(0.0), 1.0);
    assert_eq!(sanitize_scale(f32::NAN), 1.0);
    assert_eq!(sanitize_scale(1.5), 1.5);
    assert_eq!(logical_to_physical(100, 1.5), 150);
    assert_eq!(physical_to_logical(150, 1.5), 100);
    assert_eq!(dpi_for_scale(1.5), 144);
    assert_eq!(dpi_for_scale(2.0), 192);
    let rect = logical_rect_to_physical(Rect::new(10, 20, 100, 50), 1.5);
    assert_eq!(rect, Rect::new(15, 30, 150, 75));
}

#[test]
fn dib_rect_to_client_rounds_outward_and_clips() {
    let rect = dib_rect_to_client(Rect::new(1, 1, 2, 2), 4, 4, 10, 10);
    assert_eq!(rect, Some(Rect::new(2, 2, 6, 6)));
    assert_eq!(
        dib_rect_to_client(Rect::new(0, 0, 4, 4), 4, 4, 10, 10),
        Some(Rect::new(0, 0, 10, 10))
    );
    assert_eq!(dib_rect_to_client(Rect::EMPTY, 4, 4, 10, 10), None);
    assert_eq!(
        dib_rect_to_client(Rect::new(0, 0, 1, 1), 0, 4, 10, 10),
        None
    );
    assert_eq!(
        dib_rect_to_client(Rect::new(-10, 0, 11, 4), 4, 4, 4, 4),
        Some(Rect::new(0, 0, 1, 4))
    );
}

#[test]
fn lparam_words_and_wheel_accumulation() {
    let packed: isize = 0x0042_FFFE;
    assert_eq!(split_lparam(packed), (-2, 66));
    assert_eq!(split_lparam(-1), (-1, -1));
    assert_eq!(low_word(0x1234_5678), 0x5678);
    assert_eq!(high_word_i16(0x1200_5678), 0x1200);
    assert_eq!(high_word_i16(0xFFFF_0000), -1);
    let mut remainder = 0;
    assert_eq!(wheel_notches(60, &mut remainder), 0);
    assert_eq!(remainder, 60);
    assert_eq!(wheel_notches(60, &mut remainder), 1);
    assert_eq!(remainder, 0);
    assert_eq!(wheel_notches(-200, &mut remainder), -1);
    assert_eq!(remainder, -80);
    assert_eq!(wheel_notches(-40, &mut remainder), -1);
    assert_eq!(remainder, 0);
}

#[test]
fn cursor_command_equality_distinguishes_set_and_reset() {
    let image = cursor(1, 1, (0, 0), vec![1, 2, 3, 4]);
    assert_ne!(CursorCommand::Reset, CursorCommand::Set(image.clone()));
    assert_eq!(CursorCommand::Set(image.clone()), CursorCommand::Set(image));
    assert_eq!(
        DragOutStatus::from(crate::drag_out::DragOutcome::Dropped),
        DragOutStatus::Dropped
    );
    assert_eq!(
        DragOutStatus::from(crate::drag_out::DragOutcome::Cancelled),
        DragOutStatus::Cancelled
    );
    assert_eq!(
        DragOutStatus::from(crate::drag_out::DragOutcome::Unheld),
        DragOutStatus::Unheld
    );
}

#[test]
fn backends_report_their_geometry_policies() {
    assert_eq!(Win32Backend::new().policy(), GeometryPolicy::Native);
    assert_eq!(X11Backend::new().policy(), GeometryPolicy::Mirror);
    assert_eq!(WaylandBackend::new().policy(), GeometryPolicy::FocusLive);
}

#[cfg(windows)]
#[test]
#[ignore = "needs a real Windows desktop session with a message-pump window station"]
fn win32_backend_starts_presents_a_tiny_frame_and_shuts_down() {
    let sink: DragSink = Arc::new(|_| false);
    let mut backend = Win32Backend::new();
    let host = HostGeometry {
        work_area: Rect::new(0, 0, 1920, 1080),
        host_scale: 1.0,
        compositor_managed: false,
    };
    let channels = backend.start(host, sink).expect("start");
    let placement = SurfacePlacement {
        surface: 100,
        key: WindowKey {
            window_id: 1,
            pid: 1,
            bundle: String::from("test.app"),
            app: String::from("Test"),
        },
        role: WindowRole::App,
        z: 0,
        visible_rect: Rect::new(0, 0, 2, 2),
        fb_rect: Rect::new(0, 0, 2, 2),
        geometry: PlacementGeometry::Mirrored {
            rect: Rect::new(20, 20, 2, 2),
        },
        focusable: true,
        show_in_taskbar: true,
        traffic_lights: reims_stream::layout::TrafficLights::STANDARD,
    };
    let master = Arc::new(Mutex::new(FrameBuffer::new(2, 2)));
    let frames = FrameSet::new(master, Vec::new());
    let op = BlitOp {
        source: BlitSource::Master,
        src_offset: 0,
        src_stride: 8,
        src: Rect::new(0, 0, 2, 2),
        dst_x: 0,
        dst_y: 0,
        dst_stride: 8,
        rows: 2,
        row_bytes: 8,
        corners: None,
    };
    let plan = PresentPlan {
        revision: 1,
        frame_seq: 1,
        geometry_seq: Some(1),
        view: StreamView::AppWindows,
        placements: vec![placement],
        blits: vec![SurfaceBlits {
            surface: 100,
            ops: vec![op],
            clears: true,
        }],
        cursor: CursorCommand::Reset,
        focus_hint: None,
    };
    channels
        .commands
        .send(PresentCommand::Present { plan, frames })
        .expect("present");
    channels
        .commands
        .send(PresentCommand::CloseSurface(100))
        .expect("close");
    channels
        .commands
        .send(PresentCommand::Shutdown)
        .expect("shutdown");
    channels.thread.join().expect("join");
}
