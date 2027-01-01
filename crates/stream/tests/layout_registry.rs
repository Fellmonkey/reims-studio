//! Stable surface registry lifecycle tests.

use reims_stream::layout::{
    DORMANT_TTL_MS, MAX_DORMANT_SURFACES, MAX_LIVE_SURFACES, SurfaceLifecycle, SurfaceLimits,
    SurfaceRegistry, WindowRole, WindowTree,
};
use reims_stream::types::{
    MENUBAR_SURFACE_ID, MenuBarSlot, Rect, StreamView, WindowInfo, WindowSnapshot, app_surface_id,
};

fn window(id: u32, pid: i32, x: i32, minimized: bool) -> WindowInfo {
    WindowInfo {
        id,
        pid,
        layer: 0,
        z: 0,
        bundle: "com.example.App".to_owned(),
        app: "App".to_owned(),
        title: None,
        x,
        y: 10,
        w: 200,
        h: 150,
        on_screen: true,
        minimized,
    }
}

fn tree(windows: Vec<WindowInfo>, menubar: Option<MenuBarSlot>) -> WindowTree {
    WindowTree::build(
        &WindowSnapshot {
            seq: 1,
            inst: "00000000".to_owned(),
            disp: [1440, 900],
            scale: 2.0,
            front_pid: None,
            menubar,
            windows,
            received_at_ms: 0,
        },
        StreamView::AppWindows,
    )
}

fn registry() -> SurfaceRegistry {
    SurfaceRegistry::new(SurfaceLimits::default())
}

#[test]
fn default_limits_match_contract() {
    let limits = SurfaceLimits::default();
    assert_eq!(limits.max_live, MAX_LIVE_SURFACES);
    assert_eq!(limits.max_live, 64);
    assert_eq!(limits.max_dormant, MAX_DORMANT_SURFACES);
    assert_eq!(limits.max_dormant, 256);
    assert_eq!(limits.dormant_ttl_ms, DORMANT_TTL_MS);
    assert_eq!(limits.dormant_ttl_ms, 600_000);
}

#[test]
fn create_events_and_stable_sync() {
    let mut registry = registry();
    let tree = tree(
        vec![window(10, 100, 10, false), window(20, 200, 40, false)],
        Some(MenuBarSlot {
            h: 24,
            x0: 0,
            x1: 1440,
        }),
    );
    let events = registry.sync(&tree, 100);
    assert_eq!(events.len(), 3);
    let surfaces: Vec<u64> = events
        .iter()
        .map(|event| match event {
            SurfaceLifecycle::Create(state) => state.surface,
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(
        surfaces,
        vec![MENUBAR_SURFACE_ID, app_surface_id(10), app_surface_id(20)]
    );
    if let SurfaceLifecycle::Create(state) = &events[0] {
        assert!(!state.host_created);
        assert!(state.last_visible);
        assert_eq!(state.surface, MENUBAR_SURFACE_ID);
        assert_eq!(state.key.window_id, 0);
        assert_eq!(state.key.pid, 100);
        assert_eq!(
            state.role,
            WindowRole::MenuBar {
                front_pid: 100,
                bundle: "com.example.App".to_owned(),
                app: "App".to_owned(),
            }
        );
        assert_eq!(state.last_bounds, Rect::new(0, 0, 1440, 24));
        assert_eq!(state.last_z, 0);
        assert_eq!(state.last_emitted_ms, 100);
    }
    if let SurfaceLifecycle::Create(state) = &events[1] {
        assert_eq!(state.surface, app_surface_id(10));
        assert_eq!(state.last_z, 1);
    }
    let stored = registry.state(app_surface_id(10)).unwrap();
    assert!(stored.host_created);
    assert_eq!(stored.last_z, 1);
    assert!(registry.is_live(app_surface_id(10)));
    assert!(registry.is_live(MENUBAR_SURFACE_ID));
    let menu = registry
        .state(MENUBAR_SURFACE_ID)
        .expect("menu bar tracked");
    assert_eq!(menu.surface, MENUBAR_SURFACE_ID);
    assert_eq!(menu.key.window_id, 0);
    assert!(menu.host_created);
    assert!(menu.last_visible);
    assert_eq!(menu.last_z, 0);
    assert!(!registry.is_empty());

    // Unchanged tree: no events on the next sync.
    assert!(registry.sync(&tree, 200).is_empty());
    assert_eq!(
        registry.state(app_surface_id(10)).unwrap().last_emitted_ms,
        100
    );
}

#[test]
fn update_events_on_geometry_and_order_change() {
    let mut registry = registry();
    let first = tree(vec![window(10, 100, 10, false)], None);
    registry.sync(&first, 0);

    let moved = tree(vec![window(10, 100, 55, false)], None);
    let events = registry.sync(&moved, 50);
    assert_eq!(events.len(), 1);
    match &events[0] {
        SurfaceLifecycle::Update(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert_eq!(state.last_bounds.x, 55);
            assert_eq!(state.last_emitted_ms, 50);
        }
        other => panic!("unexpected event {other:?}"),
    }

    // Reorder: window 20 comes to front, window 10 moves to z = 1.
    let reordered = tree(
        vec![window(20, 200, 0, false), window(10, 100, 55, false)],
        None,
    );
    let events = registry.sync(&reordered, 80);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        SurfaceLifecycle::Create(state) if state.surface == app_surface_id(20)
    ));
    match &events[1] {
        SurfaceLifecycle::Update(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert_eq!(state.last_z, 1);
            assert_eq!(state.last_emitted_ms, 80);
        }
        other => panic!("unexpected event {other:?}"),
    }
}

#[test]
fn hide_and_show_reuse_surface_and_host_window() {
    let mut registry = registry();
    let visible = tree(vec![window(10, 100, 10, false)], None);
    registry.sync(&visible, 0);

    // Minimized -> Hide, entry becomes dormant with host_created preserved.
    let hidden = tree(vec![window(10, 100, 10, true)], None);
    let events = registry.sync(&hidden, 100);
    assert_eq!(events, vec![SurfaceLifecycle::Hide(app_surface_id(10))]);
    assert!(!registry.is_live(app_surface_id(10)));
    let state = registry.state(app_surface_id(10)).unwrap();
    assert!(!state.last_visible);
    assert!(state.host_created);
    assert_eq!(state.last_emitted_ms, 100);

    // Still hidden: no events, stays dormant.
    assert!(registry.sync(&hidden, 150).is_empty());

    // Shown again with identical geometry: Show only, no Create, no Update.
    let events = registry.sync(&visible, 200);
    assert_eq!(events, vec![SurfaceLifecycle::Show(app_surface_id(10))]);
    let state = registry.state(app_surface_id(10)).unwrap();
    assert!(state.last_visible);
    assert!(state.host_created);
    assert!(registry.is_live(app_surface_id(10)));
}

#[test]
fn vanished_window_returns_with_same_identity() {
    let mut registry = registry();
    let present = tree(vec![window(10, 100, 10, false)], None);
    registry.sync(&present, 0);

    let events = registry.sync(&tree(Vec::new(), None), 100);
    assert_eq!(events, vec![SurfaceLifecycle::Hide(app_surface_id(10))]);

    // Return with a moved position: Show then Update.
    let moved = tree(vec![window(10, 100, 77, false)], None);
    let events = registry.sync(&moved, 200);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], SurfaceLifecycle::Show(app_surface_id(10)));
    match &events[1] {
        SurfaceLifecycle::Update(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert_eq!(state.last_bounds.x, 77);
        }
        other => panic!("unexpected event {other:?}"),
    }
}

#[test]
fn hidden_node_is_created_when_first_shown() {
    let mut registry = registry();
    let hidden = tree(vec![window(10, 100, 10, true)], None);
    assert!(registry.sync(&hidden, 0).is_empty());
    assert!(registry.state(app_surface_id(10)).is_none());
    assert!(!registry.is_live(app_surface_id(10)));

    let visible = tree(vec![window(10, 100, 10, false)], None);
    let events = registry.sync(&visible, 100);
    assert_eq!(events.len(), 1);
    match &events[0] {
        SurfaceLifecycle::Create(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert!(!state.host_created);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert!(registry.state(app_surface_id(10)).unwrap().host_created);
}

#[test]
fn dormant_ttl_expiry_closes_and_recreates() {
    let mut registry = SurfaceRegistry::new(SurfaceLimits {
        max_live: MAX_LIVE_SURFACES,
        max_dormant: MAX_DORMANT_SURFACES,
        dormant_ttl_ms: 1_000,
    });
    let visible = tree(vec![window(10, 100, 10, false)], None);
    registry.sync(&visible, 0);
    registry.sync(&tree(Vec::new(), None), 100);

    assert!(registry.sync(&tree(Vec::new(), None), 1_099).is_empty());
    assert!(registry.state(app_surface_id(10)).is_some());
    let events = registry.sync(&tree(Vec::new(), None), 1_100);
    assert_eq!(events, vec![SurfaceLifecycle::Close(app_surface_id(10))]);
    assert!(registry.state(app_surface_id(10)).is_none());

    // Returning after eviction creates a fresh host window with the same surface id.
    let events = registry.sync(&visible, 1_200);
    assert_eq!(events.len(), 1);
    match &events[0] {
        SurfaceLifecycle::Create(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert!(!state.host_created);
        }
        other => panic!("unexpected event {other:?}"),
    }
}

#[test]
fn dormant_capacity_evicts_oldest() {
    let mut registry = SurfaceRegistry::new(SurfaceLimits {
        max_live: MAX_LIVE_SURFACES,
        max_dormant: 1,
        dormant_ttl_ms: DORMANT_TTL_MS,
    });
    let both = tree(
        vec![window(10, 100, 0, false), window(20, 200, 50, false)],
        None,
    );
    registry.sync(&both, 0);
    let hidden_a = tree(
        vec![window(10, 100, 0, true), window(20, 200, 50, false)],
        None,
    );
    let events = registry.sync(&hidden_a, 10);
    assert_eq!(events, vec![SurfaceLifecycle::Hide(app_surface_id(10))]);
    let hidden_b = tree(
        vec![window(10, 100, 0, true), window(20, 200, 50, true)],
        None,
    );
    let events = registry.sync(&hidden_b, 20);
    assert_eq!(
        events,
        vec![
            SurfaceLifecycle::Hide(app_surface_id(20)),
            SurfaceLifecycle::Close(app_surface_id(10))
        ]
    );
    assert!(registry.state(app_surface_id(10)).is_none());
    assert!(registry.state(app_surface_id(20)).is_some());

    // Window 10 returning needs a fresh Create with the same deterministic surface id.
    let a_visible = tree(
        vec![window(10, 100, 0, false), window(20, 200, 50, true)],
        None,
    );
    let events = registry.sync(&a_visible, 30);
    assert_eq!(events.len(), 1);
    match &events[0] {
        SurfaceLifecycle::Create(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert!(!state.host_created);
        }
        other => panic!("unexpected event {other:?}"),
    }
}

#[test]
fn live_cap_admits_frontmost_visible_nodes() {
    let mut registry = SurfaceRegistry::new(SurfaceLimits {
        max_live: 2,
        max_dormant: 8,
        dormant_ttl_ms: DORMANT_TTL_MS,
    });
    let three = tree(
        vec![
            window(10, 100, 0, false),
            window(20, 200, 30, false),
            window(30, 300, 60, false),
        ],
        None,
    );
    let events = registry.sync(&three, 0);
    assert_eq!(events.len(), 2);
    assert!(registry.is_live(app_surface_id(10)));
    assert!(registry.is_live(app_surface_id(20)));
    assert!(!registry.is_live(app_surface_id(30)));
    assert!(registry.state(app_surface_id(30)).is_none());

    // Window 30 moves to the front: window 20 is displaced to dormant and 30 is created.
    let reordered = tree(
        vec![
            window(30, 300, 60, false),
            window(10, 100, 0, false),
            window(20, 200, 30, false),
        ],
        None,
    );
    let events = registry.sync(&reordered, 100);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0], SurfaceLifecycle::Hide(app_surface_id(20)));
    match &events[1] {
        SurfaceLifecycle::Create(state) => {
            assert_eq!(state.surface, app_surface_id(30));
            assert_eq!(state.last_z, 0);
        }
        other => panic!("unexpected event {other:?}"),
    }
    match &events[2] {
        SurfaceLifecycle::Update(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert_eq!(state.last_z, 1);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert!(registry.is_live(app_surface_id(30)));
    assert!(!registry.is_live(app_surface_id(20)));
    assert!(registry.state(app_surface_id(20)).is_some());
}

#[test]
fn explicit_close_removes_live_and_dormant_surfaces() {
    let mut registry = registry();
    let visible = tree(vec![window(10, 100, 0, false)], None);
    registry.sync(&visible, 0);
    assert!(registry.close(app_surface_id(10)));
    assert!(!registry.close(app_surface_id(10)));
    assert!(registry.state(app_surface_id(10)).is_none());
    assert!(registry.is_empty());

    // Recreated after explicit close.
    let events = registry.sync(&visible, 10);
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], SurfaceLifecycle::Create(_)));

    // Dormant close.
    registry.sync(&tree(Vec::new(), None), 20);
    assert!(registry.close(app_surface_id(10)));
    assert!(registry.state(app_surface_id(10)).is_none());
    assert!(!registry.close(999));
}

#[test]
fn menubar_surface_is_created_and_follows_slot_lifecycle() {
    let mut registry = registry();
    let slot = Some(MenuBarSlot {
        h: 24,
        x0: 0,
        x1: 1440,
    });
    let with_bar = tree(vec![window(10, 100, 0, false)], slot);
    let events = registry.sync(&with_bar, 0);
    assert_eq!(events.len(), 2);
    match &events[0] {
        SurfaceLifecycle::Create(state) => {
            assert_eq!(state.surface, MENUBAR_SURFACE_ID);
            assert_eq!(state.key.window_id, 0);
            assert_eq!(state.key.pid, 100);
            assert_eq!(
                state.role,
                WindowRole::MenuBar {
                    front_pid: 100,
                    bundle: "com.example.App".to_owned(),
                    app: "App".to_owned(),
                }
            );
            assert_eq!(state.last_bounds, Rect::new(0, 0, 1440, 24));
            assert_eq!(state.last_z, 0);
            assert!(!state.host_created);
            assert!(state.last_visible);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert!(matches!(&events[1], SurfaceLifecycle::Create(state)
            if state.surface == app_surface_id(10) && state.last_z == 1));
    assert!(registry.is_live(MENUBAR_SURFACE_ID));
    let state = registry
        .state(MENUBAR_SURFACE_ID)
        .expect("menu bar tracked");
    assert_eq!(state.surface, MENUBAR_SURFACE_ID);
    assert_eq!(state.key.window_id, 0);
    assert!(state.host_created);
    assert!(state.last_visible);
    assert_eq!(state.last_z, 0);

    // Stable while the slot remains.
    assert!(registry.sync(&with_bar, 50).is_empty());
    assert!(registry.is_live(MENUBAR_SURFACE_ID));

    // Slot disappears: hide to dormant, app window moves to z = 0.
    let without_bar = tree(vec![window(10, 100, 0, false)], None);
    let events = registry.sync(&without_bar, 100);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], SurfaceLifecycle::Hide(MENUBAR_SURFACE_ID));
    match &events[1] {
        SurfaceLifecycle::Update(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert_eq!(state.last_z, 0);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert!(!registry.is_live(MENUBAR_SURFACE_ID));
    let state = registry.state(MENUBAR_SURFACE_ID).expect("dormant entry");
    assert!(!state.last_visible);
    assert!(state.host_created);
    assert_eq!(state.last_emitted_ms, 100);
    assert_eq!(state.key.window_id, 0);

    // Still absent: no events while dormant.
    assert!(registry.sync(&without_bar, 150).is_empty());
    assert!(registry.state(MENUBAR_SURFACE_ID).is_some());

    // Slot returns: reuse the same surface with Show, app window returns to z = 1.
    let events = registry.sync(&with_bar, 200);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], SurfaceLifecycle::Show(MENUBAR_SURFACE_ID));
    match &events[1] {
        SurfaceLifecycle::Update(state) => {
            assert_eq!(state.surface, app_surface_id(10));
            assert_eq!(state.last_z, 1);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert!(registry.is_live(MENUBAR_SURFACE_ID));
    assert!(registry.state(MENUBAR_SURFACE_ID).unwrap().last_visible);
}

#[test]
fn menubar_close_and_dormant_expiry_remove_the_surface() {
    let slot = Some(MenuBarSlot {
        h: 24,
        x0: 0,
        x1: 1440,
    });
    let with_bar = tree(vec![window(10, 100, 0, false)], slot);
    let without_bar = tree(vec![window(10, 100, 0, false)], None);

    // Explicit close of a live menu bar surface.
    let mut registry = registry();
    registry.sync(&with_bar, 0);
    assert!(registry.close(MENUBAR_SURFACE_ID));
    assert!(!registry.is_live(MENUBAR_SURFACE_ID));
    assert!(registry.state(MENUBAR_SURFACE_ID).is_none());
    assert!(!registry.close(MENUBAR_SURFACE_ID));
    let events = registry.sync(&with_bar, 10);
    assert!(events.iter().any(|event| matches!(
        event,
        SurfaceLifecycle::Create(state) if state.surface == MENUBAR_SURFACE_ID
    )));

    // Explicit close of a dormant menu bar surface.
    registry.sync(&without_bar, 20);
    assert!(!registry.is_live(MENUBAR_SURFACE_ID));
    assert!(registry.state(MENUBAR_SURFACE_ID).is_some());
    assert!(registry.close(MENUBAR_SURFACE_ID));
    assert!(registry.state(MENUBAR_SURFACE_ID).is_none());

    // TTL expiry closes a dormant menu bar surface.
    let mut ttl = SurfaceRegistry::new(SurfaceLimits {
        max_live: MAX_LIVE_SURFACES,
        max_dormant: MAX_DORMANT_SURFACES,
        dormant_ttl_ms: 100,
    });
    ttl.sync(&with_bar, 0);
    let events = ttl.sync(&without_bar, 50);
    assert!(events.contains(&SurfaceLifecycle::Hide(MENUBAR_SURFACE_ID)));
    let events = ttl.sync(&without_bar, 150);
    assert!(
        events.contains(&SurfaceLifecycle::Close(MENUBAR_SURFACE_ID)),
        "events {events:?}"
    );
    assert!(ttl.state(MENUBAR_SURFACE_ID).is_none());
}

#[test]
fn menubar_surface_absent_in_mac_mode_and_for_invalid_slot() {
    let slot = Some(MenuBarSlot {
        h: 24,
        x0: 0,
        x1: 1440,
    });
    let mac_tree = WindowTree::build(
        &WindowSnapshot {
            seq: 2,
            inst: "00000000".to_owned(),
            disp: [1440, 900],
            scale: 2.0,
            front_pid: None,
            menubar: slot,
            windows: vec![window(10, 100, 0, false)],
            received_at_ms: 0,
        },
        StreamView::MacMode,
    );
    assert!(mac_tree.node(MENUBAR_SURFACE_ID).is_none());
    let mut mac_registry = registry();
    let events = mac_registry.sync(&mac_tree, 0);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        SurfaceLifecycle::Create(state) if state.surface == app_surface_id(10)
    ));
    assert!(!mac_registry.is_live(MENUBAR_SURFACE_ID));
    assert!(mac_registry.state(MENUBAR_SURFACE_ID).is_none());

    let invalid_tree = tree(
        vec![window(10, 100, 0, false)],
        Some(MenuBarSlot {
            h: 0,
            x0: 0,
            x1: 1440,
        }),
    );
    let mut invalid_registry = registry();
    let events = invalid_registry.sync(&invalid_tree, 0);
    assert_eq!(events.len(), 1);
    assert!(!invalid_registry.is_live(MENUBAR_SURFACE_ID));
    assert!(invalid_registry.state(MENUBAR_SURFACE_ID).is_none());
}

#[test]
fn sync_is_deterministic_for_cloned_state() {
    let mut live = registry();
    let initial = tree(
        vec![window(10, 100, 0, false), window(20, 200, 30, false)],
        None,
    );
    live.sync(&initial, 0);
    let mut clone = live.clone();
    let next = tree(
        vec![window(30, 300, 5, false), window(10, 100, 0, true)],
        None,
    );
    assert_eq!(live.sync(&next, 100), clone.sync(&next, 100));
}
