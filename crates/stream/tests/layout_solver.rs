//! Layout solver, fit transform and visible-region tests.

#![expect(
    clippy::unwrap_used,
    reason = "integration test helper strategies and property code are test-only"
)]

use proptest::prelude::*;

use reims_stream::damage::DamageRegion;
use reims_stream::layout::{
    GeometryPolicy, HostGeometry, LayoutSolver, PlacementGeometry, SurfaceLimits, SurfacePlacement,
    SurfaceRegistry, WindowRole, WindowTree, visible_fb_region,
};
use reims_stream::types::{
    MAC_DESKTOP_SURFACE_ID, MENUBAR_SURFACE_ID, MenuBarSlot, Rect, Size, StreamView, WindowInfo,
    WindowSnapshot, app_surface_id,
};

fn win(id: u32, pid: i32, layer: i32, x: i32, y: i32, w: i32, h: i32) -> WindowInfo {
    WindowInfo {
        id,
        pid,
        layer,
        z: 0,
        bundle: "com.example.App".to_owned(),
        app: "App".to_owned(),
        title: None,
        x,
        y,
        w,
        h,
        on_screen: true,
        minimized: false,
    }
}

fn snap(disp: [u32; 2], windows: Vec<WindowInfo>, menubar: Option<MenuBarSlot>) -> WindowSnapshot {
    WindowSnapshot {
        seq: 1,
        inst: "00000000".to_owned(),
        disp,
        scale: 2.0,
        front_pid: None,
        menubar,
        windows,
        received_at_ms: 0,
    }
}

fn placement_of(layout: &reims_stream::layout::Layout, surface: u64) -> &SurfacePlacement {
    layout
        .placements
        .iter()
        .find(|placement| placement.surface == surface)
        .unwrap()
}

fn host(work_area: Rect, host_scale: f32) -> HostGeometry {
    HostGeometry {
        work_area,
        host_scale,
        compositor_managed: false,
    }
}

fn setup(snapshot: &WindowSnapshot, view: StreamView) -> (WindowTree, SurfaceRegistry) {
    let tree = WindowTree::build(snapshot, view);
    let mut registry = SurfaceRegistry::new(SurfaceLimits::default());
    registry.sync(&tree, 0);
    (tree, registry)
}

#[test]
fn mirror_fit_centers_and_scales() {
    let snapshot = snap([800, 600], vec![win(10, 100, 0, 10, 20, 200, 100)], None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(100, 50, 1000, 800), 2.0),
        (1600, 1200),
    );
    assert_eq!(layout.display_points, Size { w: 800, h: 600 });
    assert_eq!(layout.fb_to_points, (2.0, 2.0));
    assert_eq!(
        layout.fit,
        reims_stream::layout::FitTransform {
            origin_x: 100.0,
            origin_y: 75.0,
            scale: 1.25,
        }
    );
    assert_eq!(layout.fit.map_point(10.0, 20.0), (112.5, 100.0));
    assert_eq!(layout.placements.len(), 1);
    let placement = &layout.placements[0];
    assert_eq!(placement.z, 0);
    assert_eq!(placement.visible_rect, Rect::new(10, 20, 200, 100));
    assert_eq!(placement.fb_rect, Rect::new(20, 40, 400, 200));
    assert_eq!(
        placement.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(113, 100, 250, 125)
        }
    );
    assert!(placement.focusable);
    assert!(placement.show_in_taskbar);
    assert!(layout.mac_desktop.is_none());
}

#[test]
fn mirror_never_upscales_and_centers_small_display() {
    let snapshot = snap([400, 300], vec![win(10, 100, 0, 0, 0, 400, 300)], None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(100, 50, 1000, 800), 1.0),
        (800, 600),
    );
    assert_eq!(layout.fit.origin_x, 400.0);
    assert_eq!(layout.fit.origin_y, 300.0);
    assert_eq!(layout.fit.scale, 1.0);
    assert_eq!(
        layout.placements[0].geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(400, 300, 400, 300)
        }
    );
    assert_eq!(layout.placements[0].fb_rect, Rect::new(0, 0, 800, 600));
}

#[test]
fn mirror_downscales_and_centers_vertically() {
    let snapshot = snap([1000, 500], vec![win(10, 100, 0, 0, 0, 1000, 500)], None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 500, 500), 1.0),
        (1000, 500),
    );
    assert_eq!(layout.fit.scale, 0.5);
    assert_eq!(layout.fit.origin_x, 0.0);
    assert_eq!(layout.fit.origin_y, 125.0);
    assert_eq!(
        layout.placements[0].geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(0, 125, 500, 250)
        }
    );
}

#[test]
fn visible_rect_clips_and_hidden_or_offscreen_nodes_are_skipped() {
    let mut minimized = win(12, 100, 0, 10, 10, 20, 20);
    minimized.minimized = true;
    let mut off_screen = win(13, 100, 0, 10, 10, 20, 20);
    off_screen.on_screen = false;
    let windows = vec![
        win(10, 100, 0, -20, -10, 60, 50),
        win(11, 100, 0, 120, 10, 20, 20),
        minimized,
        off_screen,
        win(14, 100, 0, 10, 10, 0, 20),
        win(15, 100, 0, 80, 80, 40, 40),
    ];
    let snapshot = snap([100, 100], windows, None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 400, 400), 1.0),
        (200, 200),
    );
    let surfaces: Vec<u64> = layout.placements.iter().map(|p| p.surface).collect();
    assert_eq!(surfaces, vec![app_surface_id(10), app_surface_id(15)]);
    let first = &layout.placements[0];
    assert_eq!(first.visible_rect, Rect::new(0, 0, 40, 40));
    assert_eq!(first.fb_rect, Rect::new(0, 0, 80, 80));
    assert_eq!(
        first.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(150, 150, 40, 40)
        }
    );
    let second = &layout.placements[1];
    assert_eq!(second.visible_rect, Rect::new(80, 80, 20, 20));
    assert_eq!(second.fb_rect, Rect::new(160, 160, 40, 40));
}

#[test]
fn fb_rect_rounds_and_clips_to_framebuffer() {
    let windows = vec![
        win(10, 100, 0, 1, 1, 1, 1),
        win(11, 100, 0, 0, 0, 5, 5),
        win(12, 100, 0, 9, 9, 1, 1),
    ];
    let snapshot = snap([10, 10], windows, None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 10, 10), 1.0),
        (15, 15),
    );
    assert_eq!(layout.placements[0].fb_rect, Rect::new(2, 2, 2, 2));
    assert_eq!(layout.placements[1].fb_rect, Rect::new(0, 0, 8, 8));
    assert_eq!(layout.placements[2].fb_rect, Rect::new(14, 14, 1, 1));
    for placement in &layout.placements {
        assert!(
            placement
                .fb_rect
                .intersection(Rect::new(0, 0, 15, 15))
                .eq(&placement.fb_rect)
        );
    }
}

#[test]
fn mirror_orders_owned_nodes_directly_above_owner() {
    let snapshot = snap(
        [1000, 800],
        vec![
            win(30, 100, 8, 100, 100, 300, 200), // Sheet of app 10
            win(20, 200, 0, 50, 50, 400, 300),   // App B
            win(10, 100, 0, 200, 150, 300, 200), // App A
            win(40, 200, 101, 60, 60, 100, 100), // Popup of app 20
        ],
        Some(MenuBarSlot {
            h: 25,
            x0: 0,
            x1: 1000,
        }),
    );
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 1000, 800), 1.0),
        (1000, 800),
    );
    let order: Vec<(u64, u32)> = layout.placements.iter().map(|p| (p.surface, p.z)).collect();
    assert_eq!(
        order,
        vec![
            (MENUBAR_SURFACE_ID, 0),
            (app_surface_id(40), 1),
            (app_surface_id(20), 2),
            (app_surface_id(30), 3),
            (app_surface_id(10), 4),
        ]
    );
    let menu = placement_of(&layout, MENUBAR_SURFACE_ID);
    assert_eq!(
        menu.role,
        WindowRole::MenuBar {
            front_pid: 200,
            bundle: "com.example.App".to_owned(),
            app: "App".to_owned(),
        }
    );
    assert_eq!(menu.key.window_id, 0);
    assert_eq!(menu.key.pid, 200);
    assert_eq!(menu.visible_rect, Rect::new(0, 0, 1000, 25));
    assert_eq!(menu.fb_rect, Rect::new(0, 0, 1000, 25));
    assert_eq!(
        menu.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(0, 0, 1000, 25)
        }
    );
    assert!(!menu.focusable);
    assert!(!menu.show_in_taskbar);
    for placement in &layout.placements {
        let (focusable, taskbar) = match placement.role {
            WindowRole::MenuBar { .. } => (false, false),
            WindowRole::App => (true, true),
            WindowRole::Sheet { .. } | WindowRole::Popup { .. } => (true, false),
            _ => (false, false),
        };
        assert_eq!(placement.focusable, focusable);
        assert_eq!(placement.show_in_taskbar, taskbar);
        assert_eq!(
            placement.geometry,
            PlacementGeometry::Mirrored {
                rect: placement.visible_rect
            }
        );
    }
}

#[test]
fn focus_live_uses_managed_geometry_and_tree_order() {
    let snapshot = snap(
        [1000, 800],
        vec![
            win(30, 100, 8, 100, 100, 300, 200),
            win(20, 200, 0, 50, 50, 400, 300),
            win(10, 100, 0, 200, 150, 300, 200),
            win(40, 200, 101, 60, 60, 100, 100),
        ],
        Some(MenuBarSlot {
            h: 25,
            x0: 0,
            x1: 1000,
        }),
    );
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::FocusLive,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 1000, 800), 1.0),
        (1000, 800),
    );
    let surfaces: Vec<u64> = layout.placements.iter().map(|p| p.surface).collect();
    assert_eq!(
        surfaces,
        vec![
            MENUBAR_SURFACE_ID,
            app_surface_id(30),
            app_surface_id(20),
            app_surface_id(10),
            app_surface_id(40),
        ]
    );
    for (index, placement) in layout.placements.iter().enumerate() {
        assert_eq!(placement.z as usize, index);
    }
    let expected_parents = [
        (MENUBAR_SURFACE_ID, None, Size { w: 1000, h: 25 }),
        (
            app_surface_id(30),
            Some(app_surface_id(10)),
            Size { w: 300, h: 200 },
        ),
        (app_surface_id(20), None, Size { w: 400, h: 300 }),
        (app_surface_id(10), None, Size { w: 300, h: 200 }),
        (
            app_surface_id(40),
            Some(app_surface_id(20)),
            Size { w: 100, h: 100 },
        ),
    ];
    for (placement, (surface, parent, size)) in layout.placements.iter().zip(expected_parents) {
        assert_eq!(placement.surface, surface);
        assert_eq!(
            placement.geometry,
            PlacementGeometry::Managed {
                size_points: size,
                parent,
            }
        );
    }
    let menu = placement_of(&layout, MENUBAR_SURFACE_ID);
    assert!(matches!(menu.role, WindowRole::MenuBar { .. }));
    assert!(!menu.focusable);
    assert!(!menu.show_in_taskbar);
}

#[test]
fn owned_node_without_placed_owner_is_skipped() {
    let mut hidden_owner = win(10, 100, 0, 0, 0, 400, 300);
    hidden_owner.minimized = true;
    let snapshot = snap(
        [1000, 800],
        vec![hidden_owner, win(30, 100, 8, 100, 100, 200, 100)],
        None,
    );
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    for policy in [GeometryPolicy::Mirror, GeometryPolicy::FocusLive] {
        let layout = LayoutSolver::solve(
            &tree,
            &registry,
            policy,
            StreamView::AppWindows,
            &host(Rect::new(0, 0, 1000, 800), 1.0),
            (1000, 800),
        );
        assert!(layout.placements.is_empty());
    }
}

#[test]
fn mac_mode_single_desktop_placement() {
    let snapshot = snap(
        [800, 600],
        vec![win(10, 100, 0, 10, 10, 100, 100)],
        Some(MenuBarSlot {
            h: 24,
            x0: 0,
            x1: 800,
        }),
    );
    let (tree, registry) = setup(&snapshot, StreamView::MacMode);
    let host_geometry = host(Rect::new(0, 0, 800, 600), 1.0);
    let mirror = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::MacMode,
        &host_geometry,
        (1600, 1200),
    );
    assert!(mirror.placements.is_empty());
    let desktop = mirror.mac_desktop.as_ref().unwrap();
    assert_eq!(desktop.surface, MAC_DESKTOP_SURFACE_ID);
    assert_eq!(desktop.role, WindowRole::Desktop);
    assert_eq!(desktop.key.window_id, 0);
    assert_eq!(desktop.key.pid, -1);
    assert_eq!(desktop.z, 0);
    assert_eq!(desktop.visible_rect, Rect::new(0, 0, 800, 600));
    assert_eq!(desktop.fb_rect, Rect::new(0, 0, 1600, 1200));
    assert_eq!(
        desktop.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(0, 0, 800, 600)
        }
    );
    assert!(desktop.focusable);
    assert!(desktop.show_in_taskbar);
    assert_eq!(
        visible_fb_region(&mirror, MAC_DESKTOP_SURFACE_ID),
        DamageRegion::from_rect(Rect::new(0, 0, 1600, 1200))
    );
    assert!(visible_fb_region(&mirror, app_surface_id(10)).is_empty());

    let focus = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::FocusLive,
        StreamView::MacMode,
        &host_geometry,
        (1600, 1200),
    );
    let desktop = focus.mac_desktop.as_ref().unwrap();
    assert_eq!(
        desktop.geometry,
        PlacementGeometry::Managed {
            size_points: Size { w: 800, h: 600 },
            parent: None,
        }
    );
}

#[test]
fn visible_fb_region_subtracts_higher_surfaces() {
    let snapshot = snap(
        [100, 100],
        vec![
            win(20, 200, 0, 20, 20, 40, 40),
            win(10, 100, 0, 10, 10, 60, 60),
        ],
        Some(MenuBarSlot {
            h: 30,
            x0: 0,
            x1: 100,
        }),
    );
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 100, 100), 1.0),
        (200, 200),
    );
    let menu = placement_of(&layout, MENUBAR_SURFACE_ID);
    let front = placement_of(&layout, app_surface_id(20));
    let back = placement_of(&layout, app_surface_id(10));
    assert_eq!(menu.z, 0);
    assert_eq!(menu.fb_rect, Rect::new(0, 0, 200, 60));
    assert_eq!(front.fb_rect, Rect::new(40, 40, 80, 80));
    assert_eq!(back.fb_rect, Rect::new(20, 20, 120, 120));
    assert_eq!(
        visible_fb_region(&layout, MENUBAR_SURFACE_ID),
        DamageRegion::from_rect(menu.fb_rect)
    );

    let front_region = visible_fb_region(&layout, app_surface_id(20));
    assert_eq!(
        front_region,
        DamageRegion::from_rect(Rect::new(40, 60, 80, 60))
    );

    let back_region = visible_fb_region(&layout, app_surface_id(10));
    assert!(back_region.len() <= 16);
    for rect in back_region.rects() {
        assert!(rect.intersection(front.fb_rect).is_empty());
        assert!(rect.intersection(menu.fb_rect).is_empty());
        assert!(back.fb_rect.intersection(*rect) == *rect);
    }
    // area = 120^2 - |back ∩ menu bar| - |back ∩ front| + |back ∩ menu bar ∩ front|
    assert_eq!(back_region.area(), 120 * 120 - 120 * 40 - 80 * 80 + 80 * 20);
    assert!(back_region.contains_point(25, 80));
    assert!(back_region.contains_point(130, 80));
    assert!(back_region.contains_point(25, 130));
    assert!(back_region.contains_point(25, 60));
    assert!(!back_region.contains_point(50, 70));
    assert!(!back_region.contains_point(50, 30));
    assert!(!back_region.contains_point(130, 40));
    assert!(!back_region.contains_point(50, 100));
    assert!(!back_region.contains_point(150, 50));
    assert!(visible_fb_region(&layout, 999).is_empty());
}

#[test]
fn visible_fb_region_truncates_under_many_occluders() {
    let mut windows = Vec::new();
    for row in 0..4 {
        for col in 0..5 {
            windows.push(win(
                u32::try_from(100 + row * 5 + col).unwrap(),
                200,
                0,
                40 + col * 60,
                40 + row * 45,
                20,
                20,
            ));
        }
    }
    windows.push(win(10, 100, 0, 5, 5, 390, 390));
    let snapshot = snap([400, 400], windows, None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 400, 400), 1.0),
        (400, 400),
    );
    let region = visible_fb_region(&layout, app_surface_id(10));
    assert!(region.len() <= 16);
    assert!(!region.is_empty());
    let occluders: Vec<Rect> = layout
        .placements
        .iter()
        .filter(|p| p.surface != app_surface_id(10))
        .map(|p| p.fb_rect)
        .collect();
    for rect in region.rects() {
        for occluder in &occluders {
            assert!(rect.intersection(*occluder).is_empty());
        }
    }
    assert!(region.contains_point(6, 6));
}

#[test]
fn registry_filters_placements_only_when_populated() {
    let snapshot = snap(
        [600, 400],
        vec![
            win(10, 100, 0, 0, 0, 100, 100),
            win(20, 200, 0, 100, 0, 100, 100),
            win(30, 300, 0, 200, 0, 100, 100),
        ],
        None,
    );
    let host_geometry = host(Rect::new(0, 0, 600, 400), 1.0);
    let tree = WindowTree::build(&snapshot, StreamView::AppWindows);
    let empty = SurfaceRegistry::new(SurfaceLimits::default());
    let unfiltered = LayoutSolver::solve(
        &tree,
        &empty,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host_geometry,
        (600, 400),
    );
    assert_eq!(unfiltered.placements.len(), 3);

    let capped = SurfaceRegistry::new(SurfaceLimits {
        max_live: 2,
        ..SurfaceLimits::default()
    });
    let mut capped = capped;
    capped.sync(&tree, 0);
    let filtered = LayoutSolver::solve(
        &tree,
        &capped,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host_geometry,
        (600, 400),
    );
    let surfaces: Vec<u64> = filtered.placements.iter().map(|p| p.surface).collect();
    assert_eq!(surfaces, vec![app_surface_id(10), app_surface_id(20)]);
}

#[test]
fn degenerate_inputs_do_not_panic() {
    let host_geometry = host(Rect::new(7, 9, 500, 500), 1.0);
    let empty_tree = WindowTree::default();
    let registry = SurfaceRegistry::new(SurfaceLimits::default());
    let layout = LayoutSolver::solve(
        &empty_tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host_geometry,
        (100, 100),
    );
    assert!(layout.placements.is_empty());
    assert!(layout.mac_desktop.is_none());
    assert_eq!(layout.fb_to_points, (0.0, 0.0));
    assert_eq!(layout.fit.scale, 0.0);
    assert_eq!(layout.fit.origin_x, 7.0);
    assert_eq!(layout.fit.origin_y, 9.0);
    let mac = LayoutSolver::solve(
        &empty_tree,
        &registry,
        GeometryPolicy::FocusLive,
        StreamView::MacMode,
        &host_geometry,
        (100, 100),
    );
    assert!(mac.mac_desktop.is_none());

    // Zero framebuffer dimensions: placements exist but carry empty fb rects.
    let snapshot = snap([100, 100], vec![win(10, 100, 0, 10, 10, 50, 50)], None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let zero_fb = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 100, 100), 1.0),
        (0, 0),
    );
    assert_eq!(zero_fb.placements.len(), 1);
    assert!(zero_fb.placements[0].fb_rect.is_empty());
    assert_eq!(zero_fb.fb_to_points, (0.0, 0.0));
    assert!(visible_fb_region(&zero_fb, app_surface_id(10)).is_empty());

    // Degenerate host geometry and invalid host scale are handled without NaNs.
    for (area, scale) in [
        (Rect::new(0, 0, 0, 0), 2.0_f32),
        (Rect::EMPTY, 2.0_f32),
        (Rect::new(0, 0, 1000, 1000), f32::NAN),
        (Rect::new(0, 0, 1000, 1000), 0.0_f32),
        (Rect::new(0, 0, 1000, 1000), -3.0_f32),
        (Rect::new(0, 0, 1000, 1000), f32::INFINITY),
    ] {
        let layout = LayoutSolver::solve(
            &tree,
            &registry,
            GeometryPolicy::Mirror,
            StreamView::AppWindows,
            &host(area, scale),
            (200, 200),
        );
        assert!(layout.fit.origin_x.is_finite());
        assert!(layout.fit.origin_y.is_finite());
        assert!(layout.fit.scale.is_finite());
        assert!(layout.fit.scale >= 0.0);
        assert_eq!(layout.placements.len(), 1);
        assert!(matches!(
            layout.placements[0].geometry,
            PlacementGeometry::Mirrored { .. }
        ));
    }
    let zero_area = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(10, 10, 0, 0), 2.0),
        (200, 200),
    );
    assert_eq!(
        zero_area.placements[0].geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(10, 10, 0, 0)
        }
    );
    let valid = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 1000, 1000), f32::NAN),
        (200, 200),
    );
    assert_eq!(valid.fit.scale, 1.0);
    assert_eq!(valid.fit.origin_x, 450.0);
    assert_eq!(valid.fit.origin_y, 450.0);
}

#[test]
fn native_policy_keeps_app_windows_one_to_one_without_fit_shrink() {
    let snapshot = snap([1920, 1080], vec![win(10, 100, 0, 100, 60, 603, 505)], None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Native,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 1920, 1032), 1.0),
        (1920, 1080),
    );
    // The fit transform is still computed for callers that inspect it, but
    // Native placements ignore it.
    assert!(layout.fit.scale < 1.0);
    let placement = &layout.placements[0];
    assert_eq!(placement.visible_rect, Rect::new(100, 60, 603, 505));
    assert_eq!(placement.fb_rect, Rect::new(100, 60, 603, 505));
    assert_eq!(
        placement.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(100, 60, 603, 505)
        }
    );
}

#[test]
fn native_policy_clips_to_display_and_never_shrinks_oversized_windows() {
    let snapshot = snap(
        [1920, 1080],
        vec![
            win(10, 100, 0, -100, -50, 300, 200),
            win(11, 100, 0, 0, 0, 1920, 1080),
        ],
        None,
    );
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Native,
        StreamView::AppWindows,
        &host(Rect::new(10, 20, 1920, 1032), 1.0),
        (1920, 1080),
    );
    let clipped = layout
        .placements
        .iter()
        .find(|p| p.surface == app_surface_id(10))
        .unwrap();
    assert_eq!(clipped.visible_rect, Rect::new(0, 0, 200, 150));
    assert_eq!(clipped.fb_rect, Rect::new(0, 0, 200, 150));
    assert_eq!(
        clipped.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(10, 20, 200, 150)
        }
    );
    let oversized = layout
        .placements
        .iter()
        .find(|p| p.surface == app_surface_id(11))
        .unwrap();
    assert_eq!(oversized.visible_rect, Rect::new(0, 0, 1920, 1080));
    assert_eq!(oversized.fb_rect, Rect::new(0, 0, 1920, 1080));
    assert_eq!(
        oversized.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(10, 20, 1920, 1080)
        }
    );
}

#[test]
fn native_policy_maps_guest_points_to_host_logical_pixels_at_any_fb_density() {
    let snapshot = snap([960, 540], vec![win(10, 100, 0, 100, 50, 300, 200)], None);
    let (tree, registry) = setup(&snapshot, StreamView::AppWindows);
    let layout = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Native,
        StreamView::AppWindows,
        &host(Rect::new(0, 0, 1920, 1032), 1.25),
        (1920, 1080),
    );
    let placement = &layout.placements[0];
    assert_eq!(placement.visible_rect, Rect::new(100, 50, 300, 200));
    assert_eq!(placement.fb_rect, Rect::new(200, 100, 600, 400));
    assert_eq!(
        placement.geometry,
        PlacementGeometry::Mirrored {
            rect: Rect::new(100, 50, 300, 200)
        }
    );
}

#[test]
fn native_policy_keeps_mac_mode_fit_geometry() {
    let snapshot = snap([800, 600], vec![win(10, 100, 0, 10, 10, 100, 100)], None);
    let (tree, registry) = setup(&snapshot, StreamView::MacMode);
    let host_geometry = host(Rect::new(0, 0, 400, 300), 1.0);
    let mirror = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Mirror,
        StreamView::MacMode,
        &host_geometry,
        (1600, 1200),
    );
    let native = LayoutSolver::solve(
        &tree,
        &registry,
        GeometryPolicy::Native,
        StreamView::MacMode,
        &host_geometry,
        (1600, 1200),
    );
    let mirror_desktop = mirror.mac_desktop.as_ref().unwrap();
    let native_desktop = native.mac_desktop.as_ref().unwrap();
    assert_eq!(native_desktop.geometry, mirror_desktop.geometry);
    assert_eq!(native_desktop.fb_rect, mirror_desktop.fb_rect);
    assert_eq!(native_desktop.visible_rect, mirror_desktop.visible_rect);
}

fn prop_window_strategy() -> impl Strategy<Value = WindowInfo> {
    (
        1_i32..4,
        -40_i32..120,
        -40_i32..120,
        0_i32..120,
        0_i32..120,
        prop_oneof![Just(0_i32), Just(8_i32), Just(101_i32)],
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(pid, x, y, w, h, layer, on_screen, minimized)| WindowInfo {
                id: 0,
                pid: 100 + pid,
                layer,
                z: 0,
                bundle: "com.example.App".to_owned(),
                app: "App".to_owned(),
                title: None,
                x,
                y,
                w,
                h,
                on_screen,
                minimized,
            },
        )
}

fn prop_snapshot_and_fb_strategy() -> impl Strategy<Value = (WindowSnapshot, u16, u16)> {
    (
        1_u32..200,
        1_u32..200,
        1_u16..400,
        1_u16..400,
        prop::collection::vec(prop_window_strategy(), 0..7),
        prop_oneof![
            Just(None),
            Just(Some((0_u32, 200_u32, 20_u32))),
            Just(Some((0, 100, 20)))
        ],
    )
        .prop_map(|(disp_w, disp_h, fb_w, fb_h, mut windows, menubar)| {
            for (index, window) in windows.iter_mut().enumerate() {
                window.id = 10 + u32::try_from(index).unwrap();
            }
            let menubar = menubar.map(|(x0, x1, h)| MenuBarSlot {
                h,
                x0: x0.min(disp_w),
                x1: x1.min(disp_w),
            });
            (snap([disp_w, disp_h], windows, menubar), fb_w, fb_h)
        })
}

fn host_strategy() -> impl Strategy<Value = HostGeometry> {
    (
        -60_i32..60,
        -60_i32..60,
        1_i32..400,
        1_i32..400,
        prop_oneof![
            Just(1.0_f32),
            Just(1.25_f32),
            Just(1.5_f32),
            Just(2.0_f32),
            Just(0.5_f32)
        ],
    )
        .prop_map(|(x, y, w, h, scale)| host(Rect::new(x, y, w, h), scale))
}

proptest! {
    #[test]
    fn solve_invariants(
        (packed, fb_w, fb_h) in prop_snapshot_and_fb_strategy(),
        host_geometry in host_strategy(),
        view_mac in any::<bool>(),
        policy_focus in any::<bool>(),
    ) {
        let view = if view_mac { StreamView::MacMode } else { StreamView::AppWindows };
        let policy = if policy_focus { GeometryPolicy::FocusLive } else { GeometryPolicy::Mirror };
        let (tree, registry) = setup(&packed, view);
        let layout = LayoutSolver::solve(&tree, &registry, policy, view, &host_geometry, (fb_w, fb_h));
        let again = LayoutSolver::solve(&tree, &registry, policy, view, &host_geometry, (fb_w, fb_h));
        prop_assert_eq!(&layout, &again);
        let display = Rect::new(0, 0, i32::try_from(packed.disp[0]).unwrap(), i32::try_from(packed.disp[1]).unwrap());
        let fb_bounds = Rect::new(0, 0, i32::from(fb_w), i32::from(fb_h));
        prop_assert_eq!(layout.view, view);
        prop_assert_eq!(layout.policy, policy);
        let expected_display = Size { w: packed.disp[0], h: packed.disp[1] };
        prop_assert_eq!(layout.display_points, expected_display);
        prop_assert!(layout.fb_to_points.0.is_finite() && layout.fb_to_points.1.is_finite());
        let menubar_expected = view == StreamView::AppWindows
            && packed.menubar.is_some_and(|slot| {
                slot.h > 0
                    && slot.x0 < slot.x1
                    && slot.x1 <= packed.disp[0]
                    && slot.h <= packed.disp[1]
            });
        if menubar_expected {
            let slot = packed.menubar.expect("valid menu bar slot");
            let menu = layout.placements.first().expect("menu bar placement");
            prop_assert_eq!(menu.surface, MENUBAR_SURFACE_ID);
            prop_assert_eq!(menu.z, 0);
            prop_assert_eq!(
                menu.visible_rect,
                Rect::new(
                    i32::try_from(slot.x0).unwrap(),
                    0,
                    i32::try_from(slot.x1 - slot.x0).unwrap(),
                    i32::try_from(slot.h).unwrap(),
                )
            );
            let menu_role = matches!(&menu.role, WindowRole::MenuBar { .. });
            prop_assert!(menu_role);
            prop_assert_eq!(menu.key.window_id, 0);
            prop_assert!(!menu.focusable);
            prop_assert!(!menu.show_in_taskbar);
            if let WindowRole::MenuBar {
                front_pid,
                bundle,
                app,
            } = &menu.role
            {
                prop_assert_eq!(menu.key.pid, *front_pid);
                prop_assert_eq!(&menu.key.bundle, bundle);
                prop_assert_eq!(&menu.key.app, app);
            }
        } else {
            prop_assert!(
                layout
                    .placements
                    .iter()
                    .all(|placement| placement.surface != MENUBAR_SURFACE_ID)
            );
        }
        let mut surfaces = std::collections::HashSet::new();
        let mut last_z = None;
        for placement in &layout.placements {
            prop_assert!(surfaces.insert(placement.surface));
            let expected_z = last_z.map_or(0_u32, |z: u32| z + 1);
            prop_assert_eq!(placement.z, expected_z);
            last_z = Some(placement.z);
            prop_assert!(!placement.visible_rect.is_empty());
            prop_assert!(placement.visible_rect.intersection(display) == placement.visible_rect);
            prop_assert!(placement.fb_rect.intersection(fb_bounds) == placement.fb_rect);
            let visible_region = visible_fb_region(&layout, placement.surface);
            prop_assert!(visible_region.len() <= 16);
            for rect in visible_region.rects() {
                prop_assert!(placement.fb_rect.intersection(*rect) == *rect);
                for above in &layout.placements {
                    if above.z < placement.z {
                        prop_assert!(rect.intersection(above.fb_rect).is_empty());
                    }
                }
            }
            match &placement.role {
                WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => {
                    let owner_placement = layout.placements.iter().find(|p| p.surface == *owner);
                    prop_assert!(owner_placement.is_some());
                    if policy == GeometryPolicy::Mirror
                        && let Some(owner_placement) = owner_placement
                    {
                        prop_assert!(owner_placement.z > placement.z);
                        for between in &layout.placements {
                            if between.z > placement.z && between.z < owner_placement.z {
                                // Anything between owned node and owner must be owned by the same owner.
                                match &between.role {
                                    WindowRole::Sheet { owner: o, .. }
                                    | WindowRole::Popup { owner: o, .. } => {
                                        prop_assert_eq!(*o, *owner);
                                    }
                                    _ => prop_assert!(false, "non-owned node between owned and owner"),
                                }
                            }
                        }
                    }
                    if policy == GeometryPolicy::FocusLive {
                        let parent_ok = matches!(
                            placement.geometry,
                            PlacementGeometry::Managed { parent: Some(parent), .. } if parent == *owner
                        );
                        prop_assert!(parent_ok);
                    }
                }
                _ => {
                    if policy == GeometryPolicy::FocusLive {
                        let no_parent = matches!(
                            placement.geometry,
                            PlacementGeometry::Managed { parent: None, .. }
                        );
                        prop_assert!(no_parent);
                    }
                }
            }
            if view == StreamView::MacMode && policy == GeometryPolicy::Mirror {
                let expected_geometry = PlacementGeometry::Mirrored { rect: placement.visible_rect };
                prop_assert_eq!(placement.geometry, expected_geometry);
            }
        }
        if view == StreamView::MacMode {
            prop_assert!(layout.placements.is_empty());
            let desktop = layout.mac_desktop.as_ref().expect("mac desktop");
            prop_assert_eq!(desktop.surface, MAC_DESKTOP_SURFACE_ID);
            prop_assert!(desktop.visible_rect.intersection(display) == desktop.visible_rect);
            prop_assert!(desktop.fb_rect.intersection(fb_bounds) == desktop.fb_rect);
        } else {
            prop_assert!(layout.mac_desktop.is_none());
        }
    }
}
