use super::*;

fn sample_window(id: u32, z: u32) -> WindowInfo {
    WindowInfo {
        id,
        pid: 100,
        layer: 0,
        z,
        bundle: "com.apple.Safari".to_owned(),
        app: "Safari".to_owned(),
        title: Some("Apple".to_owned()),
        x: 10,
        y: 20,
        w: 800,
        h: 600,
        on_screen: true,
        minimized: false,
    }
}

fn sample_snapshot() -> WindowSnapshot {
    WindowSnapshot {
        seq: 7,
        inst: "3fa9c2d1".to_owned(),
        disp: [1512, 982],
        scale: 2.0,
        front_pid: Some(412),
        menubar: Some(MenuBarSlot {
            h: 37,
            x0: 0,
            x1: 1512,
        }),
        windows: vec![sample_window(1042, 0), sample_window(1043, 1)],
        received_at_ms: 1234,
    }
}

#[test]
fn rect_basics() {
    let rect = Rect::new(10, 20, 30, 40);
    assert_eq!(rect.right(), 40);
    assert_eq!(rect.bottom(), 60);
    assert_eq!(rect.area(), 1200);
    assert!(!rect.is_empty());
    assert!(Rect::EMPTY.is_empty());
    assert_eq!(Rect::default(), Rect::EMPTY);
    assert_eq!(Rect::new(5, 6, 0, 10).area(), 0);
    assert!(Rect::new(5, 6, 0, 10).is_empty());
}

#[test]
fn rect_from_corners_clamps_negative_extent() {
    assert_eq!(
        Rect::from_corners(10, 20, 40, 60),
        Rect::new(10, 20, 30, 40)
    );
    let inverted = Rect::from_corners(40, 60, 10, 20);
    assert_eq!(inverted, Rect::new(40, 60, 0, 0));
    assert!(inverted.is_empty());
}

#[test]
fn rect_contains_is_half_open() {
    let rect = Rect::new(10, 20, 5, 5);
    assert!(rect.contains(10, 20));
    assert!(rect.contains(14, 24));
    assert!(!rect.contains(15, 24));
    assert!(!rect.contains(14, 25));
    assert!(!rect.contains(9, 20));
    assert!(!Rect::EMPTY.contains(0, 0));
}

#[test]
fn rect_intersection_and_clip() {
    let a = Rect::new(0, 0, 10, 10);
    let b = Rect::new(5, 5, 10, 10);
    assert!(a.intersects(b));
    assert_eq!(a.intersection(b), Rect::new(5, 5, 5, 5));
    assert_eq!(a.clip_to(b), a.intersection(b));
    assert!(!a.intersects(Rect::new(10, 0, 5, 5)));
    assert_eq!(a.intersection(Rect::new(10, 0, 5, 5)), Rect::EMPTY);
    assert_eq!(a.clip_to(Rect::EMPTY), Rect::EMPTY);
}

#[test]
fn rect_union_bounds_ignores_empty() {
    let a = Rect::new(0, 0, 10, 10);
    let b = Rect::new(20, 30, 5, 5);
    assert_eq!(a.union_bounds(b), Rect::new(0, 0, 25, 35));
    assert_eq!(a.union_bounds(Rect::EMPTY), a);
    assert_eq!(Rect::EMPTY.union_bounds(a), a);
    assert_eq!(Rect::EMPTY.union_bounds(Rect::EMPTY), Rect::EMPTY);
    let empty_offset = Rect::new(50, 50, 0, 10);
    assert_eq!(a.union_bounds(empty_offset), a);
}

#[test]
fn rect_translate_and_inset() {
    let rect = Rect::new(10, 20, 30, 40);
    assert_eq!(rect.translate(-5, 5), Rect::new(5, 25, 30, 40));
    assert_eq!(rect.inset(2, 3), Rect::new(12, 23, 26, 34));
    assert_eq!(rect.inset(0, 0), rect);
    let collapsed = rect.inset(20, 0);
    assert_eq!(collapsed, Rect::new(30, 20, 0, 40));
    assert!(collapsed.is_empty());
    assert_eq!(rect.inset(-5, -5), rect);
}

#[test]
fn rect_serde_roundtrip() {
    let rect = Rect::new(-4, 8, 100, 50);
    let json = serde_json::to_string(&rect).unwrap();
    let back: Rect = serde_json::from_str(&json).unwrap();
    assert_eq!(back, rect);
}

#[test]
fn norm_point_validation() {
    assert_eq!(NormPoint::new(0.0, 1.0), Some(NormPoint { x: 0.0, y: 1.0 }));
    assert!(NormPoint::new(0.5, 0.25).is_some());
    assert!(NormPoint::new(-0.01, 0.5).is_none());
    assert!(NormPoint::new(0.5, 1.01).is_none());
    assert!(NormPoint::new(f64::NAN, 0.5).is_none());
    assert!(NormPoint::new(0.5, f64::INFINITY).is_none());
}

#[test]
fn profile_and_view_serde_names() {
    assert_eq!(
        serde_json::to_string(&DisplayProfile::Window).unwrap(),
        "\"window\""
    );
    assert_eq!(
        serde_json::to_string(&DisplayProfile::Stream).unwrap(),
        "\"stream\""
    );
    let profile: DisplayProfile = serde_json::from_str("\"stream\"").unwrap();
    assert_eq!(profile, DisplayProfile::Stream);

    assert_eq!(
        serde_json::to_string(&StreamView::AppWindows).unwrap(),
        "\"app_windows\""
    );
    assert_eq!(
        serde_json::to_string(&StreamView::MacMode).unwrap(),
        "\"mac_mode\""
    );
    let view: StreamView = serde_json::from_str("\"mac_mode\"").unwrap();
    assert_eq!(view, StreamView::MacMode);
    assert_eq!(StreamView::default(), StreamView::AppWindows);
}

#[test]
fn framebuffer_layout() {
    let mut fb = FrameBuffer::new(4, 3);
    assert_eq!(fb.dims(), (4, 3));
    assert_eq!(fb.stride(), 16);
    assert_eq!(fb.byte_len(), 48);
    assert_eq!(fb.pixels().len(), 48);
    assert!(fb.pixels().iter().all(|byte| *byte == 0));
    assert_eq!(fb.row_offset(0, 0), Some(0));
    assert_eq!(fb.row_offset(3, 2), Some(2 * 16 + 3 * 4));
    assert_eq!(fb.row_offset(4, 0), None);
    assert_eq!(fb.row_offset(0, 3), None);
    fb.pixels_mut()[2] = 0xAB;
    assert_eq!(fb.pixels()[2], 0xAB);

    let empty = FrameBuffer::new(0, 0);
    assert_eq!(empty.byte_len(), 0);
    assert_eq!(empty.stride(), 0);
    assert_eq!(empty.row_offset(0, 0), None);
}

#[test]
fn framebuffer_limits_match_contract() {
    assert_eq!(MAX_FB_WIDTH, 5120);
    assert_eq!(MAX_FB_HEIGHT, 2160);
    assert_eq!(MAX_FB_BYTES, 44_236_800);
    assert_eq!(
        MAX_FB_BYTES,
        usize::from(MAX_FB_WIDTH) * usize::from(MAX_FB_HEIGHT) * BYTES_PER_PIXEL as usize
    );
    assert_eq!(BYTES_PER_PIXEL, 4);
}

#[test]
fn surface_ids_are_disjoint_and_stable() {
    assert_eq!(MENUBAR_SURFACE_ID, 1);
    assert_eq!(MAC_DESKTOP_SURFACE_ID, 2);
    let surface = app_surface_id(1042);
    assert_eq!(surface, (1u64 << 32) | 1042);
    assert_ne!(surface, MENUBAR_SURFACE_ID);
    assert_ne!(surface, MAC_DESKTOP_SURFACE_ID);
    assert_ne!(app_surface_id(0), app_surface_id(1));
    assert_eq!(app_surface_id(u32::MAX), (1u64 << 32) | u64::from(u32::MAX));
}

#[test]
fn snapshot_normalized_fixes_z() {
    let mut snapshot = sample_snapshot();
    snapshot.windows[0].z = 99;
    snapshot.windows[1].z = 42;
    let normalized = snapshot.normalized().unwrap();
    assert_eq!(normalized.windows[0].z, 0);
    assert_eq!(normalized.windows[1].z, 1);
    assert_eq!(normalized.received_at_ms, 1234);
    assert_eq!(normalized.seq, 7);
}

#[test]
fn snapshot_normalized_accepts_max_windows() {
    let mut snapshot = sample_snapshot();
    snapshot.windows = (1..=MAX_WINDOWS)
        .map(|index| sample_window(u32::try_from(index).unwrap(), 0))
        .collect();
    let normalized = snapshot.normalized().unwrap();
    assert_eq!(normalized.windows.len(), MAX_WINDOWS);
    assert_eq!(normalized.windows[MAX_WINDOWS - 1].z, 255);
}

#[test]
fn snapshot_normalized_rejects_shape_errors() {
    let mut bad_display = sample_snapshot();
    bad_display.disp = [0, 982];
    assert!(matches!(
        bad_display.normalized(),
        Err(SnapshotError::InvalidDisplay {
            width: 0,
            height: 982
        })
    ));

    for scale in [f32::NAN, f32::INFINITY, 0.25, 8.5] {
        let mut bad_scale = sample_snapshot();
        bad_scale.scale = scale;
        assert!(matches!(
            bad_scale.normalized(),
            Err(SnapshotError::InvalidScale { .. })
        ));
    }

    let mut too_many = sample_snapshot();
    too_many.windows = (1..=MAX_WINDOWS + 1)
        .map(|index| sample_window(u32::try_from(index).unwrap(), 0))
        .collect();
    assert_eq!(
        too_many.normalized().unwrap_err(),
        SnapshotError::TooManyWindows {
            count: MAX_WINDOWS + 1
        }
    );

    let mut zero_id = sample_snapshot();
    zero_id.windows[0].id = 0;
    assert_eq!(
        zero_id.normalized().unwrap_err(),
        SnapshotError::InvalidWindowId { id: 0 }
    );

    let mut duplicate = sample_snapshot();
    duplicate.windows[1].id = duplicate.windows[0].id;
    assert_eq!(
        duplicate.normalized().unwrap_err(),
        SnapshotError::DuplicateWindowId { id: 1042 }
    );

    let mut negative = sample_snapshot();
    negative.windows[0].w = -1;
    assert!(matches!(
        negative.normalized(),
        Err(SnapshotError::NegativeWindowSize {
            id: 1042,
            w: -1,
            h: 600
        })
    ));

    let mut too_large = sample_snapshot();
    too_large.windows[0].h = 65_536;
    assert!(matches!(
        too_large.normalized(),
        Err(SnapshotError::WindowTooLarge { id: 1042, .. })
    ));

    for app in ["", "   "] {
        let mut empty_app = sample_snapshot();
        empty_app.windows[0].app = app.to_owned();
        assert_eq!(
            empty_app.normalized().unwrap_err(),
            SnapshotError::EmptyApp { id: 1042 }
        );
    }
}

#[test]
fn snapshot_normalized_rejects_string_violations() {
    let mut long_inst = sample_snapshot();
    long_inst.inst = "a".repeat(129);
    assert_eq!(
        long_inst.normalized().unwrap_err(),
        SnapshotError::StringTooLong {
            field: "inst",
            limit: 128
        }
    );

    let mut control_inst = sample_snapshot();
    control_inst.inst = "bad\tinst".to_owned();
    assert_eq!(
        control_inst.normalized().unwrap_err(),
        SnapshotError::ControlCharacter { field: "inst" }
    );

    let mut long_bundle = sample_snapshot();
    long_bundle.windows[0].bundle = "b".repeat(129);
    assert_eq!(
        long_bundle.normalized().unwrap_err(),
        SnapshotError::WindowStringTooLong {
            id: 1042,
            field: "bundle",
            limit: 128
        }
    );

    let mut long_app = sample_snapshot();
    long_app.windows[0].app = "a".repeat(129);
    assert!(matches!(
        long_app.normalized(),
        Err(SnapshotError::WindowStringTooLong {
            id: 1042,
            field: "app",
            ..
        })
    ));

    let mut long_title = sample_snapshot();
    long_title.windows[0].title = Some("t".repeat(513));
    assert_eq!(
        long_title.normalized().unwrap_err(),
        SnapshotError::WindowStringTooLong {
            id: 1042,
            field: "title",
            limit: 512
        }
    );

    let mut control_title = sample_snapshot();
    control_title.windows[0].title = Some("line\nbreak".to_owned());
    assert_eq!(
        control_title.normalized().unwrap_err(),
        SnapshotError::WindowControlCharacter {
            id: 1042,
            field: "title"
        }
    );
}

#[test]
fn snapshot_serde_roundtrip_and_wire_shape() {
    let mut snapshot = sample_snapshot();
    snapshot.windows[1].title = None;
    let value = serde_json::to_value(&snapshot).unwrap();
    assert!(value.get("received_at_ms").is_none());
    assert!(value["windows"][1].get("title").is_none());
    assert_eq!(value["windows"][0]["title"], "Apple");
    assert_eq!(value["disp"], serde_json::json!([1512, 982]));

    let back: WindowSnapshot = serde_json::from_value(value).unwrap();
    let mut expected = snapshot;
    expected.received_at_ms = 0;
    assert_eq!(back, expected);

    let minimal = serde_json::json!({
        "seq": 1,
        "inst": "3fa9c2d1",
        "disp": [100, 100],
        "scale": 1.0,
        "front_pid": null,
        "windows": [{
            "id": 1,
            "pid": 2,
            "layer": 0,
            "z": 0,
            "bundle": "",
            "app": "A",
            "x": 0,
            "y": 0,
            "w": 10,
            "h": 10,
            "on_screen": true,
            "minimized": false
        }]
    });
    let parsed: WindowSnapshot = serde_json::from_value(minimal.clone()).unwrap();
    assert_eq!(parsed.received_at_ms, 0);
    assert!(parsed.menubar.is_none());
    assert!(parsed.windows[0].title.is_none());

    let mut unknown_top = minimal.clone();
    unknown_top["extra"] = serde_json::json!(true);
    assert!(serde_json::from_value::<WindowSnapshot>(unknown_top).is_err());

    let mut unknown_window = minimal;
    unknown_window["windows"][0]["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<WindowSnapshot>(unknown_window).is_err());
}

#[test]
fn window_event_serde_roundtrip() {
    let events = [
        WindowEvent::Activate {
            pid: 412,
            bundle: "com.apple.Safari".to_owned(),
            app: "Safari".to_owned(),
        },
        WindowEvent::Launch {
            pid: 730,
            bundle: String::new(),
            app: "Demo".to_owned(),
        },
        WindowEvent::Terminate {
            pid: 730,
            bundle: "com.example.Demo".to_owned(),
            app: "Demo".to_owned(),
        },
        WindowEvent::Space {
            space_id: 123_456_789,
        },
    ];
    for event in &events {
        let value = serde_json::to_value(event).unwrap();
        let back: WindowEvent = serde_json::from_value(value).unwrap();
        assert_eq!(&back, event);
    }
    let activate = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(activate["type"], "activate");
    let space = serde_json::to_value(&events[3]).unwrap();
    assert_eq!(
        space,
        serde_json::json!({"type": "space", "space_id": 123_456_789})
    );

    let unknown_field = serde_json::json!({
        "type": "activate",
        "pid": 1,
        "bundle": "",
        "app": "A",
        "extra": 1
    });
    assert!(serde_json::from_value::<WindowEvent>(unknown_field).is_err());
    let unknown_type = serde_json::json!({"type": "sleep", "pid": 1});
    assert!(serde_json::from_value::<WindowEvent>(unknown_type).is_err());
}

fn sample_menu_item(title: &str) -> MenuItem {
    MenuItem {
        title: title.to_owned(),
        enabled: true,
        shortcut: None,
        children: Vec::new(),
    }
}

fn sample_menubar_snapshot() -> MenuBarSnapshot {
    MenuBarSnapshot {
        seq: 1,
        inst: "3fa9c2d1".to_owned(),
        t: 1_767_225_600_012,
        pid: 412,
        bundle: "com.apple.Terminal".to_owned(),
        app: "Terminal".to_owned(),
        menus: vec![
            MenuBarMenu {
                title: "File".to_owned(),
                enabled: true,
                items: vec![
                    MenuItem {
                        title: "New Window".to_owned(),
                        enabled: true,
                        shortcut: Some("⇧⌘N".to_owned()),
                        children: Vec::new(),
                    },
                    MenuItem {
                        title: String::new(),
                        enabled: false,
                        shortcut: None,
                        children: vec![MenuItem {
                            title: "Open…".to_owned(),
                            enabled: true,
                            shortcut: Some("⌘O".to_owned()),
                            children: Vec::new(),
                        }],
                    },
                ],
            },
            MenuBarMenu {
                title: "Help".to_owned(),
                enabled: false,
                items: vec![sample_menu_item("Terminal Help")],
            },
        ],
        received_at_ms: 9_999,
    }
}

#[test]
fn menubar_snapshot_normalizes_and_serializes_wire_shape() {
    let mut snapshot = sample_menubar_snapshot();
    snapshot.menus[1].items[0].shortcut = Some(String::new());
    let normalized = snapshot.normalized().expect("valid menubar snapshot");
    assert_eq!(normalized.received_at_ms, 9_999);
    assert!(normalized.menus[1].items[0].shortcut.is_none());
    assert_eq!(
        normalized.menus[0].items[1].children[0].shortcut.as_deref(),
        Some("⌘O")
    );

    let value = serde_json::to_value(&normalized).unwrap();
    assert!(value.get("received_at_ms").is_none());
    assert!(value.get("v").is_none());
    assert!(value.get("type").is_none());
    assert_eq!(value["menus"][0]["items"][0]["shortcut"], "⇧⌘N");
    assert!(
        value["menus"][0]["items"][0].get("children").is_none(),
        "empty children are omitted"
    );
    assert!(
        value["menus"][1]["items"][0].get("shortcut").is_none(),
        "empty shortcut is omitted after normalization"
    );
    assert_eq!(
        value["menus"][0]["items"][1]["children"][0]["title"],
        "Open…"
    );

    let back: MenuBarSnapshot = serde_json::from_value(value).unwrap();
    let mut expected = normalized;
    expected.received_at_ms = 0;
    assert_eq!(back, expected);

    let mut minimal: serde_json::Value = serde_json::to_value(&expected).unwrap();
    minimal["extra"] = serde_json::json!(true);
    assert!(
        serde_json::from_value::<MenuBarSnapshot>(minimal).is_err(),
        "unknown fields are rejected"
    );

    let mut nested_unknown = serde_json::to_value(&expected).unwrap();
    nested_unknown["menus"][0]["items"][0]["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<MenuBarSnapshot>(nested_unknown).is_err());
    let mut menu_unknown = serde_json::to_value(&expected).unwrap();
    menu_unknown["menus"][0]["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<MenuBarSnapshot>(menu_unknown).is_err());
}

#[test]
fn menubar_snapshot_rejects_bad_inst_seq_pid_and_strings() {
    for inst in ["", "3fa9c2d", "3fa9c2d1a", "zzzzzzzz", "3fa9c2d\u{1}"] {
        let mut snapshot = sample_menubar_snapshot();
        snapshot.inst = inst.to_owned();
        assert_eq!(
            snapshot.normalized().unwrap_err(),
            MenuBarError::InvalidInst,
            "inst {inst:?}"
        );
    }
    let mut upper = sample_menubar_snapshot();
    upper.inst = "3FA9C2D1".to_owned();
    assert!(upper.normalized().is_ok(), "hex case is accepted");

    let mut zero_seq = sample_menubar_snapshot();
    zero_seq.seq = 0;
    assert_eq!(zero_seq.normalized().unwrap_err(), MenuBarError::InvalidSeq);

    for pid in [0, -1, i32::MIN] {
        let mut snapshot = sample_menubar_snapshot();
        snapshot.pid = pid;
        assert_eq!(
            snapshot.normalized().unwrap_err(),
            MenuBarError::InvalidPid { pid }
        );
    }

    let mut empty_bundle = sample_menubar_snapshot();
    empty_bundle.bundle.clear();
    assert!(empty_bundle.normalized().is_ok(), "bundle may be empty");

    let mut long_bundle = sample_menubar_snapshot();
    long_bundle.bundle = "b".repeat(129);
    assert_eq!(
        long_bundle.normalized().unwrap_err(),
        MenuBarError::StringTooLong {
            field: "bundle",
            limit: 128
        }
    );
    let mut control_bundle = sample_menubar_snapshot();
    control_bundle.bundle = "com.apple.\tX".to_owned();
    assert_eq!(
        control_bundle.normalized().unwrap_err(),
        MenuBarError::ControlCharacter { field: "bundle" }
    );

    for app in ["", "   ", "\t"] {
        let mut snapshot = sample_menubar_snapshot();
        snapshot.app = app.to_owned();
        assert!(matches!(
            snapshot.normalized().unwrap_err(),
            MenuBarError::EmptyField { field: "app" } | MenuBarError::ControlCharacter { .. }
        ));
    }
    let mut long_app = sample_menubar_snapshot();
    long_app.app = "a".repeat(129);
    assert_eq!(
        long_app.normalized().unwrap_err(),
        MenuBarError::StringTooLong {
            field: "app",
            limit: 128
        }
    );

    let mut long_menu_title = sample_menubar_snapshot();
    long_menu_title.menus[0].title = "m".repeat(129);
    assert_eq!(
        long_menu_title.normalized().unwrap_err(),
        MenuBarError::StringTooLong {
            field: "menu title",
            limit: 128
        }
    );
    let mut control_menu_title = sample_menubar_snapshot();
    control_menu_title.menus[0].title = "Bad\nTitle".to_owned();
    assert_eq!(
        control_menu_title.normalized().unwrap_err(),
        MenuBarError::ControlCharacter {
            field: "menu title"
        }
    );

    let mut long_item_title = sample_menubar_snapshot();
    long_item_title.menus[0].items[0].title = "i".repeat(129);
    assert_eq!(
        long_item_title.normalized().unwrap_err(),
        MenuBarError::StringTooLong {
            field: "item title",
            limit: 128
        }
    );
    let mut control_item_title = sample_menubar_snapshot();
    control_item_title.menus[0].items[0].title = "Bad\rTitle".to_owned();
    assert_eq!(
        control_item_title.normalized().unwrap_err(),
        MenuBarError::ControlCharacter {
            field: "item title"
        }
    );
    let mut empty_item_title = sample_menubar_snapshot();
    empty_item_title.menus[0].items[0].title.clear();
    assert!(
        empty_item_title.normalized().is_ok(),
        "empty titles are allowed for separators"
    );

    let mut long_shortcut = sample_menubar_snapshot();
    long_shortcut.menus[0].items[0].shortcut = Some("s".repeat(33));
    assert_eq!(
        long_shortcut.normalized().unwrap_err(),
        MenuBarError::StringTooLong {
            field: "item shortcut",
            limit: 32
        }
    );
    let mut control_shortcut = sample_menubar_snapshot();
    control_shortcut.menus[0].items[0].shortcut = Some("⌘\nN".to_owned());
    assert_eq!(
        control_shortcut.normalized().unwrap_err(),
        MenuBarError::ControlCharacter {
            field: "item shortcut"
        }
    );
    let mut exact_limits = sample_menubar_snapshot();
    exact_limits.bundle = "b".repeat(128);
    exact_limits.app = "a".repeat(128);
    exact_limits.menus[0].title = "t".repeat(128);
    exact_limits.menus[0].items[0].title = "i".repeat(128);
    exact_limits.menus[0].items[0].shortcut = Some("s".repeat(32));
    assert!(exact_limits.normalized().is_ok(), "limits are inclusive");
}

#[test]
fn menubar_snapshot_enforces_menu_item_and_depth_limits() {
    let mut too_many_menus = sample_menubar_snapshot();
    too_many_menus.menus = (0..=MAX_MENUBAR_MENUS)
        .map(|index| MenuBarMenu {
            title: format!("M{index}"),
            enabled: true,
            items: Vec::new(),
        })
        .collect();
    assert_eq!(
        too_many_menus.normalized().unwrap_err(),
        MenuBarError::TooManyMenus {
            count: MAX_MENUBAR_MENUS + 1
        }
    );
    let mut max_menus = sample_menubar_snapshot();
    max_menus.menus = (0..MAX_MENUBAR_MENUS)
        .map(|index| MenuBarMenu {
            title: format!("M{index}"),
            enabled: true,
            items: Vec::new(),
        })
        .collect();
    assert!(max_menus.normalized().is_ok(), "menu limit is inclusive");

    let mut too_many_items = sample_menubar_snapshot();
    too_many_items.menus = vec![MenuBarMenu {
        title: "File".to_owned(),
        enabled: true,
        items: (0..=MAX_MENUBAR_ITEMS)
            .map(|_| sample_menu_item("item"))
            .collect(),
    }];
    assert_eq!(
        too_many_items.normalized().unwrap_err(),
        MenuBarError::TooManyItems {
            count: MAX_MENUBAR_ITEMS + 1
        }
    );

    fn nested_item(depth: usize) -> MenuItem {
        let mut item = sample_menu_item("level");
        if depth > 1 {
            item.children.push(nested_item(depth - 1));
        }
        item
    }
    let mut at_limit = sample_menubar_snapshot();
    at_limit.menus = vec![MenuBarMenu {
        title: "File".to_owned(),
        enabled: true,
        items: vec![nested_item(MAX_MENUBAR_DEPTH)],
    }];
    assert!(at_limit.normalized().is_ok(), "depth limit is inclusive");

    let mut too_deep = sample_menubar_snapshot();
    too_deep.menus = vec![MenuBarMenu {
        title: "File".to_owned(),
        enabled: true,
        items: vec![nested_item(MAX_MENUBAR_DEPTH + 1)],
    }];
    assert_eq!(
        too_deep.normalized().unwrap_err(),
        MenuBarError::DepthExceeded
    );

    let mut exact_items = sample_menubar_snapshot();
    exact_items.menus = vec![MenuBarMenu {
        title: "File".to_owned(),
        enabled: true,
        items: (0..MAX_MENUBAR_ITEMS)
            .map(|_| sample_menu_item("item"))
            .collect(),
    }];
    assert!(exact_items.normalized().is_ok(), "item limit is inclusive");
}
