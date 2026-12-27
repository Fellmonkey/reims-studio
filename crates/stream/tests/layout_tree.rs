//! Window tree classification, front-application resolution and invariants.

#![expect(
    clippy::unwrap_used,
    reason = "integration test helpers and property strategies are test-only"
)]

use proptest::prelude::*;

use reims_stream::layout::{
    FrontApp, FrontSource, SYSTEM_BUNDLES, WindowKey, WindowRole, WindowTree,
};
use reims_stream::types::{
    MENUBAR_SURFACE_ID, MenuBarSlot, Rect, Size, StreamView, WindowEvent, WindowInfo,
    WindowSnapshot, app_surface_id,
};

fn window(id: u32, pid: i32, layer: i32, bundle: &str, app: &str) -> WindowInfo {
    WindowInfo {
        id,
        pid,
        layer,
        z: 0,
        bundle: bundle.to_owned(),
        app: app.to_owned(),
        title: None,
        x: 10,
        y: 20,
        w: 100,
        h: 80,
        on_screen: true,
        minimized: false,
    }
}

fn snapshot(
    windows: Vec<WindowInfo>,
    menubar: Option<MenuBarSlot>,
    front_pid: Option<i32>,
) -> WindowSnapshot {
    WindowSnapshot {
        seq: 1,
        inst: "00000000".to_owned(),
        disp: [1440, 900],
        scale: 2.0,
        front_pid,
        menubar,
        windows,
        received_at_ms: 0,
    }
}

#[test]
fn classification_and_filtering() {
    let mut windows = vec![
        window(1, 10, -1, "com.apple.finder", "Finder"),
        window(2, 11, 0, "com.apple.dock", "Dock"),
        window(3, 12, 0, "com.apple.controlcenter", "Control Center"),
        window(4, 13, 0, "com.apple.wallpaper.extension", "Wallpaper"),
        window(5, 14, 0, "com.apple.ScreenSaver.Engine", "ScreenSaver"),
    ];
    let mut safari = window(10, 100, 0, "com.example.Safari", "Safari");
    safari.title = Some("  Hello  ".to_owned());
    windows.push(safari);
    let mut notes = window(20, 200, 0, "com.example.Notes", "Notes");
    notes.title = Some("   ".to_owned());
    notes.on_screen = false;
    notes.minimized = false;
    windows.push(notes);
    windows.push(window(30, 100, 1, "com.example.Safari", "Safari")); // Sheet
    windows.push(window(31, 100, 20, "com.example.Safari", "Safari")); // Sheet (upper bound)
    windows.push(window(40, 200, 21, "com.example.Notes", "Notes")); // Popup
    windows.push(window(41, 200, 200, "com.example.Notes", "Notes")); // Popup (upper bound)
    windows.push(window(50, 100, 201, "com.example.Safari", "Safari")); // System
    windows.push(window(60, 999, 5, "com.example.Orphan", "Orphan")); // no app pid
    windows.push(window(61, 999, 101, "com.example.Orphan", "Orphan")); // no app pid

    let tree = WindowTree::build(&snapshot(windows, None, None), StreamView::AppWindows);
    assert_eq!(tree.display_points, Size { w: 1440, h: 900 });
    let ids: Vec<u32> = tree.nodes.iter().map(|node| node.key.window_id).collect();
    assert_eq!(ids, vec![10, 20, 30, 31, 40, 41]);
    for (index, node) in tree.nodes.iter().enumerate() {
        assert_eq!(node.z as usize, index);
        assert_eq!(node.surface, app_surface_id(node.key.window_id));
        assert!(!matches!(
            node.role,
            WindowRole::Dock | WindowRole::Desktop | WindowRole::System
        ));
    }
    assert_eq!(tree.nodes[0].title.as_deref(), Some("  Hello  "));
    assert_eq!(tree.nodes[1].title, None);
    assert_eq!(
        tree.nodes[2].role,
        WindowRole::Sheet {
            owner: app_surface_id(10),
            owner_pid: 100
        }
    );
    assert_eq!(
        tree.nodes[3].role,
        WindowRole::Sheet {
            owner: app_surface_id(10),
            owner_pid: 100
        }
    );
    assert_eq!(
        tree.nodes[4].role,
        WindowRole::Popup {
            owner: app_surface_id(20),
            owner_pid: 200
        }
    );
    assert_eq!(
        tree.nodes[5].role,
        WindowRole::Popup {
            owner: app_surface_id(20),
            owner_pid: 200
        }
    );
    assert!(!tree.nodes[1].visible);
    assert!(!tree.nodes[1].on_screen);
    assert!(tree.nodes[0].visible);

    let apps: Vec<u32> = tree.app_nodes().map(|node| node.key.window_id).collect();
    assert_eq!(apps, vec![10, 20]);
    assert_eq!(tree.visible_app_count(), 1);
    assert!(tree.node(app_surface_id(40)).is_some());
    assert!(tree.node(app_surface_id(1)).is_none());
}

#[test]
fn sheet_attaches_to_frontmost_app_of_pid() {
    let mut windows = vec![
        window(11, 100, 0, "com.example.App", "App"),
        window(12, 100, 0, "com.example.App", "App"),
        window(30, 100, 8, "com.example.App", "App"),
    ];
    windows[1].x = 40;
    let tree = WindowTree::build(&snapshot(windows, None, None), StreamView::AppWindows);
    let sheet = tree.nodes.iter().find(|n| n.key.window_id == 30).unwrap();
    assert_eq!(
        sheet.role,
        WindowRole::Sheet {
            owner: app_surface_id(11),
            owner_pid: 100
        }
    );
}

#[test]
fn menubar_is_first_in_app_windows_and_absent_in_mac_mode() {
    let mut hidden = window(20, 200, 0, "com.example.Notes", "Notes");
    hidden.minimized = true;
    let windows = vec![window(10, 100, 0, "com.example.Safari", "Safari"), hidden];
    let menubar = Some(MenuBarSlot {
        h: 37,
        x0: 10,
        x1: 1440,
    });
    let snap = snapshot(windows.clone(), menubar, Some(200));

    let tree = WindowTree::build(&snap, StreamView::AppWindows);
    assert_eq!(tree.nodes.len(), 3);
    let bar = &tree.nodes[0];
    assert_eq!(bar.surface, MENUBAR_SURFACE_ID);
    assert_eq!(bar.z, 0);
    assert_eq!(bar.key.window_id, 0);
    assert_eq!(bar.key.pid, 100);
    assert_eq!(bar.key.bundle, "com.example.Safari");
    assert_eq!(bar.key.app, "Safari");
    assert_eq!(bar.bounds, Rect::new(10, 0, 1430, 37));
    assert_eq!(bar.title, None);
    assert!(bar.visible && bar.on_screen && !bar.minimized);
    assert_eq!(
        bar.role,
        WindowRole::MenuBar {
            front_pid: 100,
            bundle: "com.example.Safari".to_owned(),
            app: "Safari".to_owned()
        }
    );
    assert_eq!(tree.nodes[1].key.window_id, 10);
    assert_eq!(tree.nodes[1].z, 1);
    assert_eq!(tree.nodes[2].key.window_id, 20);
    assert_eq!(tree.nodes[2].z, 2);

    let mac = WindowTree::build(&snap, StreamView::MacMode);
    assert!(mac.nodes.iter().all(|n| n.surface != MENUBAR_SURFACE_ID));
    assert_eq!(mac.nodes[0].key.window_id, 10);
    assert_eq!(mac.nodes[0].z, 0);
    assert_eq!(mac.nodes[1].z, 1);
}

#[test]
fn invalid_menubar_slots_are_ignored() {
    let windows = vec![window(10, 100, 0, "com.example.Safari", "Safari")];
    let invalid = [
        MenuBarSlot {
            h: 0,
            x0: 0,
            x1: 100,
        },
        MenuBarSlot {
            h: 24,
            x0: 50,
            x1: 50,
        },
        MenuBarSlot {
            h: 24,
            x0: 0,
            x1: 1441,
        },
    ];
    for slot in invalid {
        let tree = WindowTree::build(
            &snapshot(windows.clone(), Some(slot), None),
            StreamView::AppWindows,
        );
        assert_eq!(tree.nodes.len(), 1);
        assert_eq!(tree.nodes[0].key.window_id, 10);
    }
}

#[test]
fn menubar_front_app_falls_back_to_header_and_unknown() {
    let mut hidden = window(20, 200, 0, "com.example.Notes", "Notes");
    hidden.on_screen = false;
    let slot = Some(MenuBarSlot {
        h: 24,
        x0: 0,
        x1: 1440,
    });

    let header = WindowTree::build(
        &snapshot(vec![hidden.clone()], slot, Some(200)),
        StreamView::AppWindows,
    );
    let bar = &header.nodes[0];
    assert_eq!(bar.surface, MENUBAR_SURFACE_ID);
    assert_eq!(bar.key.pid, 200);
    assert_eq!(bar.key.bundle, "com.example.Notes");
    assert_eq!(bar.key.app, "Notes");

    let unknown = WindowTree::build(
        &snapshot(vec![hidden], slot, Some(777)),
        StreamView::AppWindows,
    );
    let bar = &unknown.nodes[0];
    assert_eq!(bar.key.pid, 777);
    assert_eq!(bar.key.bundle, "");
    assert_eq!(bar.key.app, "");
    assert_eq!(
        bar.role,
        WindowRole::MenuBar {
            front_pid: 777,
            bundle: String::new(),
            app: String::new()
        }
    );

    let none = WindowTree::build(&snapshot(Vec::new(), slot, None), StreamView::AppWindows);
    let bar = &none.nodes[0];
    assert_eq!(bar.key.pid, -1);
    assert_eq!(bar.key.window_id, 0);
    assert_eq!(bar.key.bundle, "");
    assert_eq!(bar.key.app, "");
}

#[test]
fn front_app_priority_rules() {
    let mut hidden = window(20, 200, 0, "com.example.Notes", "Notes");
    hidden.minimized = true;
    let windows = vec![
        window(30, 300, 3, "com.example.Sheet", "SheetApp"),
        window(10, 100, 0, "com.example.Safari", "Safari"),
        hidden,
    ];
    let snap = snapshot(windows, None, Some(200));
    let tree = WindowTree::build(&snap, StreamView::AppWindows);

    let activate = WindowEvent::Activate {
        pid: 300,
        bundle: "com.example.Event".to_owned(),
        app: "EventApp".to_owned(),
    };
    let event = tree
        .front_app(Some(200), Some(&activate))
        .expect("activate resolves");
    assert_eq!(event.source, FrontSource::Event);
    assert_eq!(event.pid, 300);
    assert_eq!(event.bundle, "com.example.Event");
    assert_eq!(event.app, "EventApp");

    let space = WindowEvent::Space { space_id: 9 };
    let from_window = tree
        .front_app(Some(200), Some(&space))
        .expect("visible window resolves");
    assert_eq!(from_window.source, FrontSource::Window);
    assert_eq!(from_window.pid, 100);
    assert_eq!(from_window.bundle, "com.example.Safari");
    assert_eq!(from_window.app, "Safari");

    // No visible app window: header pid with metadata from a known window of that pid.
    let hidden_only = WindowTree::build(
        &snapshot(
            vec![{
                let mut w = window(20, 200, 0, "com.example.Notes", "Notes");
                w.minimized = true;
                w
            }],
            None,
            Some(200),
        ),
        StreamView::AppWindows,
    );
    let header = hidden_only.front_app(Some(200), None).unwrap();
    assert_eq!(header.source, FrontSource::Header);
    assert_eq!(header.pid, 200);
    assert_eq!(header.bundle, "com.example.Notes");
    assert_eq!(header.app, "Notes");

    let unknown = FrontApp::resolve(&hidden_only, Some(999), None).unwrap();
    assert_eq!(unknown.source, FrontSource::Header);
    assert_eq!(unknown.bundle, "");
    assert_eq!(unknown.app, "");

    assert!(FrontApp::resolve(&hidden_only, None, None).is_none());
}

#[test]
fn window_key_equality_and_hash_use_window_id_only() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let a = WindowKey {
        window_id: 42,
        pid: 1,
        bundle: "a".to_owned(),
        app: "A".to_owned(),
    };
    let b = WindowKey {
        window_id: 42,
        pid: 2,
        bundle: "b".to_owned(),
        app: "B".to_owned(),
    };
    let c = WindowKey {
        window_id: 43,
        pid: 1,
        bundle: "a".to_owned(),
        app: "A".to_owned(),
    };
    assert_eq!(a, b);
    assert_ne!(a, c);
    let hash = |key: &WindowKey| {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
    };
    assert_eq!(hash(&a), hash(&b));
}

#[test]
fn system_bundles_include_required_patterns() {
    for required in [
        "com.apple.dock",
        "com.apple.windowmanager",
        "com.apple.controlcenter",
        "com.apple.systemuiserver",
        "com.apple.notificationcenterui",
        "com.apple.wallpaper*",
        "com.apple.Spotlight",
        "com.apple.loginwindow",
        "com.apple.ScreenSaver*",
        "com.apple.TextInputMenuAgent",
        "com.apple.talagent",
        "com.apple.dockhelper",
    ] {
        assert!(SYSTEM_BUNDLES.contains(&required), "missing {required}");
    }
}

fn window_strategy() -> impl Strategy<Value = WindowInfo> {
    (
        0_i32..5,
        0_i32..6,
        -2_i32..230,
        any::<bool>(),
        any::<bool>(),
        0_u32..5,
        prop_oneof![
            Just(None),
            Just(Some(" ".to_owned())),
            Just(Some("T".to_owned()))
        ],
    )
        .prop_map(
            |(pid, layer, raw_layer, on_screen, minimized, id, title)| WindowInfo {
                id: id + 1,
                pid: if pid == 4 { 99 } else { 100 + pid },
                layer: if layer == 5 { raw_layer } else { layer },
                z: 0,
                bundle: match pid {
                    0 => "com.apple.dock".to_owned(),
                    1 => "com.apple.Safari".to_owned(),
                    2 => "com.example.Notes".to_owned(),
                    _ => "com.example.Other".to_owned(),
                },
                app: "App".to_owned(),
                title,
                x: -20 + layer * 5,
                y: -10 + raw_layer,
                w: i32::try_from((id * 17) % 120).unwrap(),
                h: i32::try_from((id * 13) % 90).unwrap(),
                on_screen,
                minimized,
            },
        )
}

fn snapshot_strategy() -> impl Strategy<Value = (WindowSnapshot, StreamView)> {
    (
        prop::collection::vec(window_strategy(), 0..12),
        prop_oneof![
            Just(None),
            Just(Some(MenuBarSlot {
                h: 24,
                x0: 0,
                x1: 1440
            })),
            Just(Some(MenuBarSlot {
                h: 0,
                x0: 0,
                x1: 10
            })),
            Just(Some(MenuBarSlot {
                h: 24,
                x0: 0,
                x1: 2000
            }))
        ],
        prop_oneof![Just(None), Just(Some(100)), Just(Some(101)), Just(Some(99))],
        prop_oneof![Just(StreamView::AppWindows), Just(StreamView::MacMode)],
    )
        .prop_map(|(mut windows, menubar, front_pid, view)| {
            let mut seen = std::collections::HashSet::new();
            windows.retain(|w| seen.insert(w.id));
            (snapshot(windows, menubar, front_pid), view)
        })
}

proptest! {
    #[test]
    fn tree_build_invariants((snap, view) in snapshot_strategy()) {
        let tree = WindowTree::build(&snap, view);
        let again = WindowTree::build(&snap, view);
        prop_assert_eq!(&tree, &again);
        let expected_display = Size { w: snap.disp[0], h: snap.disp[1] };
        prop_assert_eq!(tree.display_points, expected_display);
        prop_assert!(tree.nodes.len() <= snap.windows.len() + 1);
        let mut surfaces = std::collections::HashSet::new();
        for (index, node) in tree.nodes.iter().enumerate() {
            prop_assert_eq!(node.z as usize, index);
            prop_assert!(surfaces.insert(node.surface));
            prop_assert!(!matches!(node.role, WindowRole::Dock | WindowRole::Desktop | WindowRole::System));
            if node.surface == MENUBAR_SURFACE_ID {
                prop_assert_eq!(node.key.window_id, 0);
                prop_assert!(node.visible && node.on_screen && !node.minimized);
                prop_assert!(view == StreamView::AppWindows);
            } else {
                prop_assert_eq!(node.surface, app_surface_id(node.key.window_id));
                prop_assert_eq!(node.visible, node.on_screen && !node.minimized);
                if let Some(title) = &node.title {
                    prop_assert!(!title.trim().is_empty());
                }
            }
            match &node.role {
                WindowRole::Sheet { owner, owner_pid } | WindowRole::Popup { owner, owner_pid } => {
                    let owner_node = tree.nodes.iter().find(|n| n.surface == *owner);
                    prop_assert!(owner_node.is_some());
                    if let Some(owner_node) = owner_node {
                        prop_assert!(matches!(owner_node.role, WindowRole::App));
                        prop_assert_eq!(owner_node.key.pid, *owner_pid);
                    }
                }
                _ => {}
            }
        }
        let app_count = tree.app_nodes().count();
        let visible_apps = u32::try_from(tree.app_nodes().filter(|n| n.visible).count()).unwrap();
        prop_assert_eq!(visible_apps, tree.visible_app_count());
        prop_assert!(tree.visible_app_count() as usize <= app_count);
        if let Some(mb) = snap.menubar {
            let valid = mb.h > 0 && mb.x0 < mb.x1 && mb.x1 <= snap.disp[0];
            let has_bar = tree.nodes.iter().any(|n| n.surface == MENUBAR_SURFACE_ID);
            prop_assert_eq!(has_bar, view == StreamView::AppWindows && valid);
        }
        // Front app resolution never depends on header when a visible app window exists.
        let front = tree.front_app(snap.front_pid, None);
        if tree.nodes.iter().any(|n| matches!(n.role, WindowRole::App) && n.visible) {
            prop_assert_eq!(front.map(|f| f.source), Some(FrontSource::Window));
        } else if let Some(pid) = snap.front_pid {
            let front = front.expect("header resolves");
            prop_assert_eq!(front.source, FrontSource::Header);
            prop_assert_eq!(front.pid, pid);
        } else {
            prop_assert!(front.is_none());
        }
    }
}
