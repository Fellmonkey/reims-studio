//! Unit tests for the Wayland backend's pure helpers and identity rules.

use reims_stream::input::HostKey;
use reims_stream::layout::{
    GeometryPolicy, HostGeometry, PlacementGeometry, SurfacePlacement, TrafficLights, WindowKey,
    WindowRole,
};
use reims_stream::rfb::CursorImage;
use reims_stream::types::{MAC_DESKTOP_SURFACE_ID, MENUBAR_SURFACE_ID, Rect, Size};

use super::WaylandBackend;
use super::model::{
    Hit, HitZones, ResizeEdge, ScrollAccumulator, app_id_for, buffer_layout, clamp_to_bounds,
    cursor_argb, dirty_rect, fallback_arrow_cursor, hit_test, hit_zones_for, host_key_from_evdev,
    initial_title, logical_size_for, sanitize_app_id_part, text_from_utf8,
};
use super::uri::{UriListError, format_uri_list, parse_uri_list};
use crate::present::{PresentBackend, PresentKind, PresentPlan, PresentedRect, map_pointer};

fn placement(geometry: PlacementGeometry, fb: Rect, role: WindowRole) -> SurfacePlacement {
    SurfacePlacement {
        surface: 42,
        key: WindowKey {
            window_id: 7,
            pid: 12,
            bundle: String::from("com.apple.Safari"),
            app: String::from("Safari"),
        },
        role,
        z: 0,
        visible_rect: Rect::new(10, 20, 800, 600),
        fb_rect: fb,
        geometry,
        focusable: true,
        show_in_taskbar: true,
        traffic_lights: TrafficLights::STANDARD,
    }
}

#[test]
fn backend_reports_wayland_and_focus_live() {
    let backend = WaylandBackend::new();
    assert_eq!(backend.kind(), PresentKind::Wayland);
    assert_eq!(backend.policy(), GeometryPolicy::FocusLive);
    let _ = HostGeometry {
        work_area: Rect::new(0, 0, 1920, 1080),
        host_scale: 1.0,
        compositor_managed: true,
    };
    let _ = std::mem::size_of::<PresentPlan>();
    let _ = PresentedRect {
        image_rect: Rect::EMPTY,
        presented: Rect::EMPTY,
    };
}

#[test]
fn titles_and_app_ids_follow_the_linux_convention() {
    assert_eq!(initial_title(MAC_DESKTOP_SURFACE_ID, "Finder"), "Mac mode");
    assert_eq!(initial_title(42, " Safari "), "Safari");
    assert_eq!(initial_title(42, "   "), "Reims Studio");
    assert_eq!(
        app_id_for(42, "com.apple.Safari", "Safari"),
        "reims-com.apple.Safari"
    );
    assert_eq!(
        app_id_for(42, "com.example.My App!", "App"),
        "reims-com.example.My-App"
    );
    assert_eq!(app_id_for(42, "", "Messages"), "reims-app-Messages");
    assert_eq!(app_id_for(42, "", ""), "reims-app");
    assert_eq!(
        app_id_for(MAC_DESKTOP_SURFACE_ID, "com.apple.Safari", "Safari"),
        "reims-mac-mode"
    );
    assert_eq!(
        app_id_for(MENUBAR_SURFACE_ID, "com.apple.Safari", "Safari"),
        "reims-menubar"
    );
    assert_eq!(sanitize_app_id_part("a///b..c"), "a-b..c");
    assert_eq!(sanitize_app_id_part("   "), "");
}

#[test]
fn logical_sizes_scale_managed_points_and_respect_bounds() {
    let managed = placement(
        PlacementGeometry::Managed {
            size_points: Size { w: 800, h: 600 },
            parent: None,
        },
        Rect::new(0, 0, 800, 600),
        WindowRole::App,
    );
    assert_eq!(logical_size_for(&managed, 1.0), (800, 600));
    assert_eq!(logical_size_for(&managed, 1.5), (1200, 900));
    assert_eq!(logical_size_for(&managed, f32::NAN), (800, 600));
    let mirrored = placement(
        PlacementGeometry::Mirrored {
            rect: Rect::new(0, 0, 640, 480),
        },
        Rect::new(0, 0, 800, 600),
        WindowRole::App,
    );
    assert_eq!(logical_size_for(&mirrored, 2.0), (640, 480));
    assert_eq!(clamp_to_bounds((1200, 900), Some((1024, 768))), (1024, 768));
    assert_eq!(clamp_to_bounds((0, 0), None), (1, 1));
    assert_eq!(clamp_to_bounds((500, 400), Some((0, 0))), (500, 400));
}

#[test]
fn hit_test_finds_resize_edges_corners_and_drag_strip() {
    let app = hit_zones_for(&WindowRole::App);
    assert_eq!(
        hit_test(1.0, 1.0, 800, 600, app),
        Hit::Resize(ResizeEdge::TopLeft)
    );
    assert_eq!(
        hit_test(799.0, 1.0, 800, 600, app),
        Hit::Resize(ResizeEdge::TopRight)
    );
    assert_eq!(
        hit_test(1.0, 599.0, 800, 600, app),
        Hit::Resize(ResizeEdge::BottomLeft)
    );
    assert_eq!(
        hit_test(799.0, 599.0, 800, 600, app),
        Hit::Resize(ResizeEdge::BottomRight)
    );
    assert_eq!(
        hit_test(799.0, 300.0, 800, 600, app),
        Hit::Resize(ResizeEdge::Right)
    );
    assert_eq!(
        hit_test(400.0, 597.0, 800, 600, app),
        Hit::Resize(ResizeEdge::Bottom)
    );
    assert_eq!(
        hit_test(400.0, 2.0, 800, 600, app),
        Hit::Resize(ResizeEdge::Top)
    );
    assert_eq!(hit_test(400.0, 20.0, 800, 600, app), Hit::Drag);
    assert_eq!(hit_test(79.0, 20.0, 800, 600, app), Hit::Content);
    assert_eq!(hit_test(80.0, 20.0, 800, 600, app), Hit::Drag);
    assert_eq!(hit_test(400.0, 29.0, 800, 600, app), Hit::Content);
    assert_eq!(hit_test(-1.0, 20.0, 800, 600, app), Hit::Content);
    assert_eq!(hit_test(400.0, 20.0, 0, 600, app), Hit::Content);
    // Narrow windows keep the right half of the title strip draggable.
    assert_eq!(hit_test(49.0, 12.0, 100, 80, app), Hit::Content);
    assert_eq!(hit_test(50.0, 12.0, 100, 80, app), Hit::Drag);
}

#[test]
fn hit_test_other_roles_do_not_resize_or_drag() {
    let sheet = hit_zones_for(&WindowRole::Sheet {
        owner: 1,
        owner_pid: 9,
    });
    assert_eq!(hit_test(1.0, 1.0, 800, 600, sheet), Hit::Drag);
    assert_eq!(hit_test(400.0, 15.0, 800, 600, sheet), Hit::Drag);
    assert_eq!(hit_test(400.0, 40.0, 800, 600, sheet), Hit::Content);
    for role in [
        WindowRole::Popup {
            owner: 1,
            owner_pid: 9,
        },
        WindowRole::MenuBar {
            front_pid: 9,
            bundle: String::from("a"),
            app: String::from("A"),
        },
        WindowRole::Desktop,
    ] {
        let zones = hit_zones_for(&role);
        assert_eq!(
            zones,
            HitZones {
                resizable: false,
                drag_strip: 0,
                drag_left_inset: 0
            }
        );
        assert_eq!(hit_test(1.0, 1.0, 800, 600, zones), Hit::Content);
        assert_eq!(hit_test(400.0, 10.0, 800, 600, zones), Hit::Content);
    }
}

#[test]
fn scroll_accumulator_combines_value120_discrete_and_continuous_deltas() {
    let mut acc = ScrollAccumulator::new();
    assert_eq!(acc.push(60, 0, 0.0), 0);
    assert_eq!(acc.push(60, 0, 0.0), 1);
    assert_eq!(acc.push(240, 0, 0.0), 2);
    assert_eq!(acc.push(-120, 0, 0.0), -1);
    let mut discrete = ScrollAccumulator::new();
    assert_eq!(discrete.push(0, 1, 0.0), 1);
    assert_eq!(discrete.push(0, -2, 0.0), -2);
    let mut continuous = ScrollAccumulator::new();
    assert_eq!(continuous.push(0, 0, 12.0), 0);
    assert_eq!(continuous.push(0, 0, 12.0), 1);
    assert_eq!(continuous.push(0, 0, 30.0), 1);
    assert_eq!(continuous.push(0, 0, f64::NAN), 0);
    assert_eq!(continuous.push(0, 0, 0.0), 0);
}

#[test]
fn key_text_and_evdev_mapping_cover_physical_positions() {
    assert_eq!(text_from_utf8(Some("a")), Some('a'));
    assert_eq!(text_from_utf8(Some("é")), Some('é'));
    assert_eq!(text_from_utf8(Some("😀")), Some('😀'));
    assert_eq!(text_from_utf8(Some("ab")), None);
    assert_eq!(text_from_utf8(Some("\u{7}")), None);
    assert_eq!(text_from_utf8(Some("")), None);
    assert_eq!(text_from_utf8(None), None);
    assert_eq!(host_key_from_evdev(1), Some(HostKey::Escape));
    assert_eq!(host_key_from_evdev(2), Some(HostKey::Digit1));
    assert_eq!(host_key_from_evdev(11), Some(HostKey::Digit0));
    assert_eq!(host_key_from_evdev(16), Some(HostKey::Q));
    assert_eq!(host_key_from_evdev(30), Some(HostKey::A));
    assert_eq!(host_key_from_evdev(42), Some(HostKey::ShiftLeft));
    assert_eq!(host_key_from_evdev(54), Some(HostKey::ShiftRight));
    assert_eq!(host_key_from_evdev(29), Some(HostKey::ControlLeft));
    assert_eq!(host_key_from_evdev(97), Some(HostKey::ControlRight));
    assert_eq!(host_key_from_evdev(56), Some(HostKey::AltLeft));
    assert_eq!(host_key_from_evdev(100), Some(HostKey::AltRight));
    assert_eq!(host_key_from_evdev(125), Some(HostKey::MetaLeft));
    assert_eq!(host_key_from_evdev(126), Some(HostKey::MetaRight));
    assert_eq!(host_key_from_evdev(86), Some(HostKey::IntlBackslash));
    assert_eq!(host_key_from_evdev(96), Some(HostKey::NumpadEnter));
    assert_eq!(host_key_from_evdev(28), Some(HostKey::Enter));
    assert_eq!(host_key_from_evdev(88), Some(HostKey::F12));
    assert_eq!(host_key_from_evdev(183), Some(HostKey::F13));
    assert_eq!(host_key_from_evdev(190), Some(HostKey::F20));
    assert_eq!(host_key_from_evdev(103), Some(HostKey::ArrowUp));
    assert_eq!(host_key_from_evdev(111), Some(HostKey::Delete));
    assert_eq!(host_key_from_evdev(999), None);
}

#[test]
fn buffer_layout_and_dirty_rect_clip_and_reject_bad_sizes() {
    let layout = buffer_layout(4, 2).expect("layout");
    assert_eq!(layout.stride, 16);
    assert_eq!(layout.len, 32);
    assert_eq!(buffer_layout(0, 10), None);
    assert_eq!(buffer_layout(10, 0), None);
    assert_eq!(buffer_layout(5121, 10), None);
    assert_eq!(buffer_layout(10, 2161), None);
    assert!(buffer_layout(5120, 2160).is_some());
    assert_eq!(dirty_rect(1, 1, 2, 2, 4, 4), Some(Rect::new(1, 1, 2, 2)));
    assert_eq!(dirty_rect(3, 3, 5, 5, 4, 4), Some(Rect::new(3, 3, 1, 1)));
    assert_eq!(dirty_rect(4, 0, 1, 1, 4, 4), None);
    assert_eq!(dirty_rect(u32::MAX, 0, 10, 10, 4, 4), None);
}

#[test]
fn cursor_conversion_premultiplies_and_validates_images() {
    let image = CursorImage {
        width: 2,
        height: 1,
        hotspot_x: 1,
        hotspot_y: 0,
        pixels: vec![
            200, 100, 50, 255, // opaque
            100, 50, 200, 128, // half transparent
        ],
    };
    let argb = cursor_argb(&image).expect("cursor");
    assert_eq!((argb.width, argb.height), (2, 1));
    assert_eq!((argb.hotspot_x, argb.hotspot_y), (1, 0));
    assert_eq!(&argb.bytes[0..4], &[50, 100, 200, 255]);
    assert_eq!(&argb.bytes[4..8], &[100, 25, 50, 128]);
    let bad_hotspot = CursorImage {
        hotspot_x: 2,
        ..image.clone()
    };
    assert!(cursor_argb(&bad_hotspot).is_none());
    let bad_len = CursorImage {
        pixels: vec![0; 7],
        ..image
    };
    assert!(cursor_argb(&bad_len).is_none());
    let arrow = fallback_arrow_cursor();
    assert_eq!((arrow.width, arrow.height), (16, 16));
    assert_eq!(arrow.bytes.len(), 16 * 16 * 4);
    assert_eq!(&arrow.bytes[0..4], &[0, 0, 0, 255]);
    assert_eq!(&arrow.bytes[4..8], &[0, 0, 0, 0]);
}

#[test]
fn uri_list_parses_local_files_comments_and_escapes() {
    let payload = b"# comment\r\nfile:///home/user/My%20File.txt\r\n\
        file://localhost/tmp/caf%C3%A9.txt\r\nfile:///a/%23b%25c\r\n\r\n";
    let paths = parse_uri_list(payload).expect("paths");
    assert_eq!(
        paths,
        vec![
            String::from("/home/user/My File.txt"),
            String::from("/tmp/café.txt"),
            String::from("/a/#b%c"),
        ]
    );
    assert_eq!(
        parse_uri_list(b"file:///one\n"),
        Ok(vec![String::from("/one")])
    );
    assert_eq!(parse_uri_list(b""), Err(UriListError::Empty));
    assert_eq!(parse_uri_list(b"# only\n\n"), Err(UriListError::Empty));
    assert_eq!(
        parse_uri_list(b"file://remote-host/tmp/a"),
        Err(UriListError::RemoteHost)
    );
    assert_eq!(
        parse_uri_list(b"http://example/a"),
        Err(UriListError::InvalidLine)
    );
    assert_eq!(
        parse_uri_list(b"file:///tmp/%2"),
        Err(UriListError::BadEscape)
    );
    assert_eq!(
        parse_uri_list(b"file:///tmp/%GG"),
        Err(UriListError::BadEscape)
    );
    assert_eq!(
        parse_uri_list(b"file:///tmp/a%00b"),
        Err(UriListError::InvalidPath)
    );
    assert_eq!(
        parse_uri_list(b"file:///tmp/a?x=1"),
        Err(UriListError::InvalidLine)
    );
    assert_eq!(
        parse_uri_list(b"file:///tmp/%FF"),
        Err(UriListError::InvalidPath)
    );
}

#[test]
fn uri_list_rejects_too_many_entries_and_oversized_payloads() {
    let mut many = String::new();
    for index in 0..65 {
        many.push_str(&format!("file:///tmp/f{index}\n"));
    }
    assert_eq!(parse_uri_list(many.as_bytes()), Err(UriListError::TooMany));
    let oversized = vec![b'x'; super::uri::MAX_URI_LIST_BYTES + 1];
    assert_eq!(parse_uri_list(&oversized), Err(UriListError::TooLarge));
    let mut ok = String::new();
    for index in 0..64 {
        ok.push_str(&format!("file:///tmp/f{index}\r\n"));
    }
    assert_eq!(parse_uri_list(ok.as_bytes()).map(|v| v.len()), Ok(64));
}

#[test]
fn uri_list_formatting_round_trips_and_validates_paths() {
    let paths = ["/home/user/My File #1.txt", "/tmp/café/%raw"];
    let payload = format_uri_list(&paths).expect("payload");
    assert!(payload.contains("file:///home/user/My%20File%20%231.txt\r\n"));
    assert!(payload.contains("file:///tmp/caf%C3%A9/%25raw\r\n"));
    let parsed = parse_uri_list(payload.as_bytes()).expect("parsed");
    assert_eq!(parsed, vec![String::from(paths[0]), String::from(paths[1])]);
    assert_eq!(format_uri_list(&[]), Err(UriListError::Empty));
    assert_eq!(
        format_uri_list(&["relative/path"]),
        Err(UriListError::NotAbsolute)
    );
    let too_many: Vec<&str> = vec!["/a"; 65];
    assert_eq!(format_uri_list(&too_many), Err(UriListError::TooMany));
}

#[test]
fn presented_rect_mapping_matches_drop_target_model() {
    let presented = PresentedRect {
        image_rect: Rect::new(0, 0, 900, 600),
        presented: Rect::new(100, 60, 900, 600),
    };
    let (nx, ny, inside) = map_pointer(&presented, Size { w: 1280, h: 800 }, 450.0, 300.0);
    assert!(inside);
    assert!((nx - 550.0 / 1280.0).abs() < 1e-9);
    assert!((ny - 360.0 / 800.0).abs() < 1e-9);
}
