//! Blit planning, copying, corner masking and frame-set tests.

#![expect(
    clippy::unwrap_used,
    reason = "integration test helpers and property checks are test-only"
)]

use std::sync::{Arc, Mutex};

use proptest::prelude::*;

use reims_stream::blit::{
    BlitOp, BlitSource, CornerClip, CornerStyle, FrameSet, apply_corner_mask, blit_in_bounds,
    copy_blit, corner_mask, damage_bounds, plan_blits,
};
use reims_stream::damage::DamageRegion;
use reims_stream::layout::{
    FitTransform, GeometryPolicy, Layout, PlacementGeometry, SurfacePlacement, TrafficLights,
    WindowKey, WindowRole, visible_fb_region,
};
use reims_stream::types::{
    FrameBuffer, MAC_DESKTOP_SURFACE_ID, Rect, Size, StreamView, SurfaceId, app_surface_id,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w, h)
}

fn placement(surface: SurfaceId, key_id: u32, z: u32, fb_rect: Rect) -> SurfacePlacement {
    SurfacePlacement {
        surface,
        key: WindowKey {
            window_id: key_id,
            pid: 100,
            bundle: "com.example.App".to_owned(),
            app: "App".to_owned(),
        },
        role: WindowRole::App,
        z,
        visible_rect: fb_rect,
        fb_rect,
        geometry: PlacementGeometry::Mirrored { rect: fb_rect },
        focusable: true,
        show_in_taskbar: true,
        traffic_lights: TrafficLights::STANDARD,
    }
}

fn layout_with(placements: Vec<SurfacePlacement>) -> Layout {
    Layout {
        view: StreamView::AppWindows,
        policy: GeometryPolicy::Mirror,
        display_points: Size { w: 0, h: 0 },
        fb_to_points: (1.0, 1.0),
        placements,
        mac_desktop: None,
        fit: FitTransform {
            origin_x: 0.0,
            origin_y: 0.0,
            scale: 1.0,
        },
    }
}

fn master_fill(width: u16, height: u16, tag: u8) -> FrameBuffer {
    let mut fb = FrameBuffer::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let offset = usize::from(y) * usize::from(width) * 4 + usize::from(x) * 4;
            let pixel = [
                u8::try_from(x % 251).unwrap(),
                u8::try_from(y % 251).unwrap(),
                tag,
                0xFF,
            ];
            fb.pixels_mut()[offset..offset + 4].copy_from_slice(&pixel);
        }
    }
    fb
}

fn fb_pixel(fb: &FrameBuffer, x: u16, y: u16) -> [u8; 4] {
    let offset = usize::from(y) * usize::from(fb.width) * 4 + usize::from(x) * 4;
    let mut out = [0_u8; 4];
    out.copy_from_slice(&fb.pixels()[offset..offset + 4]);
    out
}

fn dst_pixel(dest: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let offset = usize::try_from(y * width * 4 + x * 4).unwrap();
    let mut out = [0_u8; 4];
    out.copy_from_slice(&dest[offset..offset + 4]);
    out
}

fn dst_size(layout: &Layout) -> impl Fn(SurfaceId) -> Option<(u32, u32)> + '_ {
    move |surface: SurfaceId| {
        layout
            .placements
            .iter()
            .chain(layout.mac_desktop.iter())
            .find(|p| p.surface == surface)
            .and_then(|p| {
                Some((
                    u32::try_from(p.fb_rect.w).ok().filter(|w| *w > 0)?,
                    u32::try_from(p.fb_rect.h).ok().filter(|h| *h > 0)?,
                ))
            })
    }
}

#[test]
fn damage_bounds_is_bounding_box() {
    assert_eq!(damage_bounds(&DamageRegion::empty()), None);
    let single = DamageRegion::from_rect(rect(5, 6, 10, 20));
    assert_eq!(damage_bounds(&single), Some(rect(5, 6, 10, 20)));
    let mut two = DamageRegion::empty();
    two.add(rect(2, 3, 4, 5));
    two.add(rect(20, 10, 6, 7));
    assert_eq!(damage_bounds(&two), Some(rect(2, 3, 24, 14)));
}

#[test]
fn plan_blits_clips_damage_and_orders_ops() {
    let top = app_surface_id(1);
    let bottom = app_surface_id(2);
    let layout = layout_with(vec![
        placement(top, 1, 0, rect(40, 30, 80, 50)),
        placement(bottom, 2, 1, rect(20, 20, 100, 70)),
    ]);
    let damage = DamageRegion::from_rect(rect(0, 0, 200, 100));
    let sizes = dst_size(&layout);
    let plan = plan_blits(&layout, &damage, (200, 100), &sizes, &[], &[]);
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].surface, top);
    assert_eq!(plan[1].surface, bottom);
    assert!(!plan[0].clears && !plan[1].clears);

    assert_eq!(plan[0].ops.len(), 1);
    let op = &plan[0].ops[0];
    assert_eq!(op.source, BlitSource::Master);
    assert_eq!(op.src, rect(40, 30, 80, 50));
    assert_eq!(op.src_stride, 800);
    assert_eq!(op.src_offset, 30 * 800 + 40 * 4);
    assert_eq!((op.dst_x, op.dst_y), (0, 0));
    assert_eq!(op.dst_stride, 320);
    assert_eq!(op.rows, 50);
    assert_eq!(op.row_bytes, 320);

    let bottom_plan = &plan[1];
    assert_eq!(bottom_plan.ops.len(), 3);
    let expected_dst = [(0, 0, 100, 10), (0, 10, 20, 50), (0, 60, 100, 10)];
    let expected_src = [
        rect(20, 20, 100, 10),
        rect(20, 30, 20, 50),
        rect(20, 80, 100, 10),
    ];
    for (op, ((dx, dy, w, h), src)) in bottom_plan
        .ops
        .iter()
        .zip(expected_dst.into_iter().zip(expected_src))
    {
        assert_eq!(op.source, BlitSource::Master);
        assert_eq!(
            (op.dst_x, op.dst_y),
            (u32::try_from(dx).unwrap(), u32::try_from(dy).unwrap())
        );
        assert_eq!(op.src, src);
        assert_eq!(i32::try_from(op.row_bytes).unwrap(), w * 4);
        assert_eq!(i32::try_from(op.rows).unwrap(), h);
        assert_eq!(op.src_stride, 800);
        assert_eq!(
            u32::try_from(op.src.y).unwrap() * 800 + u32::try_from(op.src.x).unwrap() * 4,
            u32::try_from(op.src_offset).unwrap()
        );
        assert_eq!(
            op.src_offset,
            usize::try_from(op.src.y).unwrap() * 800 + usize::try_from(op.src.x).unwrap() * 4
        );
        assert!(blit_in_bounds(op, 200 * 100 * 4, 100 * 70 * 4));
    }
    for ops in [&plan[0].ops, &plan[1].ops] {
        assert!(
            ops.windows(2)
                .all(|pair| { (pair[0].dst_y, pair[0].dst_x) <= (pair[1].dst_y, pair[1].dst_x) })
        );
    }
    let again = plan_blits(&layout, &damage, (200, 100), &sizes, &[], &[]);
    assert_eq!(plan, again);
}

#[test]
fn expose_adds_visible_ops_and_sets_clears() {
    let top = app_surface_id(1);
    let bottom = app_surface_id(2);
    let layout = layout_with(vec![
        placement(top, 1, 0, rect(40, 30, 80, 50)),
        placement(bottom, 2, 1, rect(20, 20, 100, 70)),
    ]);
    let sizes = dst_size(&layout);
    let expose = [(bottom, rect(0, 0, 200, 100))];
    let plan = plan_blits(
        &layout,
        &DamageRegion::empty(),
        (200, 100),
        &sizes,
        &expose,
        &[],
    );
    assert_eq!(plan.len(), 1);
    let entry = &plan[0];
    assert_eq!(entry.surface, bottom);
    assert!(
        !entry.clears,
        "a partial expose must not clear pixels the plan does not cover"
    );
    assert_eq!(entry.ops.len(), 3);
    let visible = visible_fb_region(&layout, bottom);
    assert_eq!(visible.area(), 100 * 70 - 80 * 50);
    for op in &entry.ops {
        assert_eq!(op.source, BlitSource::Master);
        let master_rect = rect(
            op.src.x,
            op.src.y,
            i32::try_from(op.row_bytes / 4).unwrap(),
            i32::try_from(op.rows).unwrap(),
        );
        for y in master_rect.y..master_rect.bottom() {
            for x in master_rect.x..master_rect.right() {
                assert!(visible.contains_point(x, y));
            }
        }
    }
    // A cache fill covering the occluded rest makes the frame complete, so
    // the exposed surface may be cleared before the ops are applied.
    let fill = DamageRegion::from_rect(rect(20, 20, 100, 70));
    let complete = plan_blits(
        &layout,
        &DamageRegion::empty(),
        (200, 100),
        &sizes,
        &expose,
        &[(bottom, &fill)],
    );
    let entry = complete
        .iter()
        .find(|entry| entry.surface == bottom)
        .expect("bottom surface");
    assert!(entry.clears);
    assert!(
        entry
            .ops
            .iter()
            .any(|op| op.source == BlitSource::Window(bottom))
    );
    // Unknown surface ids in expose are ignored.
    let plan = plan_blits(
        &layout,
        &DamageRegion::empty(),
        (200, 100),
        &sizes,
        &[(999, rect(0, 0, 10, 10))],
        &[],
    );
    assert!(plan.is_empty());
}

#[test]
fn cache_fills_are_disjoint_from_master_and_each_other() {
    let surface = app_surface_id(7);
    let fb = rect(10, 10, 40, 30);
    let occluder_a = rect(20, 15, 20, 15);
    let occluder_b = rect(12, 12, 4, 4);
    let layout = layout_with(vec![
        placement(app_surface_id(5), 5, 0, occluder_a),
        placement(app_surface_id(6), 6, 0, occluder_b),
        placement(surface, 7, 1, fb),
    ]);
    let sizes = dst_size(&layout);
    let damage = DamageRegion::from_rect(rect(12, 12, 6, 6));
    let mut fill = DamageRegion::empty();
    fill.add(fb);
    fill.add(rect(25, 20, 10, 10));
    let plan = plan_blits(
        &layout,
        &damage,
        (100, 100),
        &sizes,
        &[],
        &[(surface, &fill)],
    );
    let entry = plan
        .iter()
        .find(|entry| entry.surface == surface)
        .expect("target surface");
    assert!(!entry.clears);
    // Master ops cover the damaged visible part; cache ops cover only the two
    // occluded areas (never currently visible pixels).
    assert_eq!(entry.ops.len(), 4);
    assert_eq!(
        entry
            .ops
            .iter()
            .filter(|op| op.source == BlitSource::Master)
            .count(),
        2
    );
    let visible = visible_fb_region(&layout, surface);
    let cache_ops: Vec<&BlitOp> = entry
        .ops
        .iter()
        .filter(|op| op.source == BlitSource::Window(surface))
        .collect();
    assert_eq!(cache_ops.len(), 2);
    let mut rects: Vec<Rect> = Vec::new();
    let mut covered_occluded_area = 0_i64;
    for op in &entry.ops {
        let dst_rect = rect(
            i32::try_from(op.dst_x).unwrap(),
            i32::try_from(op.dst_y).unwrap(),
            i32::try_from(op.row_bytes / 4).unwrap(),
            i32::try_from(op.rows).unwrap(),
        );
        rects.push(dst_rect);
        if op.source == BlitSource::Window(surface) {
            assert_eq!(op.src_stride, 40 * 4);
            assert_eq!(
                (op.dst_x, op.dst_y),
                (
                    u32::try_from(op.src.x).unwrap(),
                    u32::try_from(op.src.y).unwrap()
                )
            );
            assert_eq!(
                op.src_offset,
                usize::try_from(op.src.y).unwrap() * 160 + usize::try_from(op.src.x).unwrap() * 4
            );
            assert!(blit_in_bounds(op, 40 * 30 * 4, 40 * 30 * 4));
            let master_rect = rect(fb.x + op.src.x, fb.y + op.src.y, op.src.w, op.src.h);
            assert!(fb.intersection(master_rect) == master_rect);
            for y in master_rect.y..master_rect.bottom() {
                for x in master_rect.x..master_rect.right() {
                    assert!(!visible.contains_point(x, y));
                }
            }
            covered_occluded_area += master_rect.area();
        }
        assert!(blit_in_bounds(op, 100 * 100 * 4, 40 * 30 * 4));
    }
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            assert!(rects[i].intersection(rects[j]).is_empty());
        }
    }
    assert_eq!(covered_occluded_area, occluder_a.area() + occluder_b.area());
}

#[test]
fn cache_fills_drop_when_master_budget_is_full() {
    let surface = app_surface_id(3);
    let fb = rect(0, 0, 100, 100);
    // A front surface covers the bottom strip, so a cache fill can only ever
    // paint those occluded pixels.
    let occluder = rect(0, 80, 100, 20);
    let layout = layout_with(vec![
        placement(app_surface_id(2), 2, 0, occluder),
        placement(surface, 3, 1, fb),
    ]);
    let sizes = dst_size(&layout);
    let mut damage = DamageRegion::empty();
    for row in 0..4 {
        for col in 0..4 {
            damage.add(rect(col * 20, row * 20, 5, 5));
        }
    }
    assert_eq!(damage.len(), 16);
    let fill = DamageRegion::from_rect(fb);
    let plan = plan_blits(
        &layout,
        &damage,
        (100, 100),
        &sizes,
        &[],
        &[(surface, &fill)],
    );
    let entry = plan
        .iter()
        .find(|entry| entry.surface == surface)
        .expect("target surface");
    assert_eq!(entry.ops.len(), 16);
    assert!(entry.ops.iter().all(|op| op.source == BlitSource::Master));

    // With slack in the budget, cache ops are capped to the remaining slots.
    let mut lighter = DamageRegion::empty();
    for index in 0..10_i32 {
        lighter.add(rect(index * 9, 0, 4, 100));
    }
    assert_eq!(lighter.len(), 10);
    let plan = plan_blits(
        &layout,
        &lighter,
        (100, 100),
        &sizes,
        &[],
        &[(surface, &fill)],
    );
    let entry = plan
        .iter()
        .find(|entry| entry.surface == surface)
        .expect("target surface");
    assert!(entry.ops.len() <= 16);
    let master_count = entry
        .ops
        .iter()
        .filter(|op| op.source == BlitSource::Master)
        .count();
    assert_eq!(master_count, 10);
    assert_eq!(entry.ops.len(), 11);
    assert_eq!(
        entry
            .ops
            .iter()
            .filter(|op| op.source == BlitSource::Window(surface))
            .count(),
        1
    );
    let mut dst_rects = Vec::new();
    for op in &entry.ops {
        dst_rects.push(rect(
            i32::try_from(op.dst_x).unwrap(),
            i32::try_from(op.dst_y).unwrap(),
            op.src.w,
            op.src.h,
        ));
    }
    for i in 0..dst_rects.len() {
        for j in (i + 1)..dst_rects.len() {
            let a = &entry.ops[i];
            let b = &entry.ops[j];
            if a.source != b.source {
                assert!(dst_rects[i].intersection(dst_rects[j]).is_empty());
            }
        }
    }
}

#[test]
fn plan_blits_respects_master_dims_and_destination_size() {
    let surface = app_surface_id(5);
    let fb = rect(10, 10, 60, 40);
    let layout = layout_with(vec![placement(surface, 5, 0, fb)]);
    let damage = DamageRegion::from_rect(rect(0, 0, 500, 500));

    // Master framebuffer smaller than the layout's fb_rect.
    let plan = plan_blits(&layout, &damage, (30, 25), &|_| Some((60, 40)), &[], &[]);
    assert_eq!(plan.len(), 1);
    let ops = &plan[0].ops;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].src, rect(10, 10, 20, 15));
    assert_eq!((ops[0].dst_x, ops[0].dst_y), (0, 0));
    assert!(blit_in_bounds(&ops[0], 30 * 25 * 4, 60 * 40 * 4));

    // Destination buffer smaller than fb_rect clips ops to the destination.
    let plan = plan_blits(&layout, &damage, (200, 200), &|_| Some((20, 12)), &[], &[]);
    assert_eq!(plan[0].ops.len(), 1);
    assert_eq!(plan[0].ops[0].src, rect(10, 10, 20, 12));
    assert_eq!(plan[0].ops[0].dst_stride, 80);
    assert!(blit_in_bounds(&plan[0].ops[0], 200 * 200 * 4, 20 * 12 * 4));

    // Missing or empty destination buffers skip the surface.
    assert!(plan_blits(&layout, &damage, (200, 200), &|_| None, &[], &[]).is_empty());
    assert!(plan_blits(&layout, &damage, (200, 200), &|_| Some((0, 10)), &[], &[]).is_empty());
    assert!(plan_blits(&layout, &damage, (0, 0), &|_| Some((60, 40)), &[], &[]).is_empty());

    // Zero-sized exposed surface with an empty visible region is skipped.
    let mut empty_layout = layout_with(vec![placement(surface, 5, 0, Rect::EMPTY)]);
    assert!(
        plan_blits(
            &empty_layout,
            &damage,
            (200, 200),
            &|_| Some((10, 10)),
            &[(surface, rect(0, 0, 10, 10))],
            &[],
        )
        .is_empty()
    );
    empty_layout.placements[0].fb_rect = fb;
    assert!(
        plan_blits(
            &empty_layout,
            &damage,
            (200, 200),
            &|_| Some((60, 40)),
            &[],
            &[]
        )[0]
        .ops
        .len()
            == 1
    );
}

#[test]
fn cache_fills_apply_to_fully_occluded_surface() {
    let front = app_surface_id(1);
    let back = app_surface_id(2);
    let layout = layout_with(vec![
        placement(front, 1, 0, rect(0, 0, 40, 30)),
        placement(back, 2, 1, rect(0, 0, 40, 30)),
    ]);
    let sizes = dst_size(&layout);
    let fill = DamageRegion::from_rect(rect(0, 0, 40, 30));
    let plan = plan_blits(
        &layout,
        &DamageRegion::empty(),
        (40, 30),
        &sizes,
        &[],
        &[(back, &fill)],
    );
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].surface, back);
    assert!(!plan[0].clears);
    assert!(!plan[0].ops.is_empty());
    for op in &plan[0].ops {
        assert_eq!(op.source, BlitSource::Window(back));
        assert!(blit_in_bounds(op, 40 * 30 * 4, 40 * 30 * 4));
    }
    assert_eq!(
        plan[0]
            .ops
            .iter()
            .map(|op| i64::from(op.src.w) * i64::from(op.src.h))
            .sum::<i64>(),
        40 * 30
    );
}

#[test]
fn expose_cache_fills_only_repaint_occluded_pixels() {
    let top = app_surface_id(1);
    let bottom = app_surface_id(2);
    let top_fb = rect(40, 30, 80, 50);
    let bottom_fb = rect(20, 20, 100, 70);
    let layout = layout_with(vec![
        placement(top, 1, 0, top_fb),
        placement(bottom, 2, 1, bottom_fb),
    ]);
    let sizes = dst_size(&layout);
    let expose = [(bottom, rect(0, 0, 200, 100))];
    // Clean cache covers the entire exposed surface, including currently
    // visible pixels; stale cache data must not be used there.
    let fill = DamageRegion::from_rect(bottom_fb);
    let plan = plan_blits(
        &layout,
        &DamageRegion::empty(),
        (200, 100),
        &sizes,
        &expose,
        &[(bottom, &fill)],
    );
    assert_eq!(plan.len(), 1);
    let entry = &plan[0];
    assert_eq!(entry.surface, bottom);
    assert!(entry.clears);
    let visible = visible_fb_region(&layout, bottom);
    assert_eq!(visible.area(), bottom_fb.area() - top_fb.area());

    let mut master_area = 0_i64;
    let mut cache_area = 0_i64;
    let mut master_rects = Vec::new();
    let mut cache_rects = Vec::new();
    for op in &entry.ops {
        let master_rect = rect(op.src.x, op.src.y, op.src.w, op.src.h);
        let dst_rect = rect(
            i32::try_from(op.dst_x).unwrap(),
            i32::try_from(op.dst_y).unwrap(),
            op.src.w,
            op.src.h,
        );
        match op.source {
            BlitSource::Master => {
                for y in master_rect.y..master_rect.bottom() {
                    for x in master_rect.x..master_rect.right() {
                        assert!(visible.contains_point(x, y));
                    }
                }
                master_area += master_rect.area();
                master_rects.push(master_rect);
            }
            BlitSource::Window(surface) => {
                assert_eq!(surface, bottom);
                let cache_master = rect(
                    bottom_fb.x + op.src.x,
                    bottom_fb.y + op.src.y,
                    op.src.w,
                    op.src.h,
                );
                for y in cache_master.y..cache_master.bottom() {
                    for x in cache_master.x..cache_master.right() {
                        assert!(!visible.contains_point(x, y));
                    }
                }
                cache_area += cache_master.area();
                cache_rects.push(cache_master);
            }
        }
        assert!(blit_in_bounds(op, 200 * 100 * 4, 100 * 70 * 4));
        let local_rect = match op.source {
            BlitSource::Master => rect(
                master_rect.x - bottom_fb.x,
                master_rect.y - bottom_fb.y,
                master_rect.w,
                master_rect.h,
            ),
            BlitSource::Window(_) => rect(op.src.x, op.src.y, op.src.w, op.src.h),
        };
        assert_eq!(dst_rect, local_rect);
    }
    assert_eq!(master_area, visible.area());
    assert_eq!(cache_area, top_fb.area());
    for a in &cache_rects {
        for b in &master_rects {
            assert!(a.intersection(*b).is_empty());
        }
        for b in &cache_rects {
            if a != b {
                assert!(a.intersection(*b).is_empty());
            }
        }
    }
    assert_eq!(master_area + cache_area, bottom_fb.area());
}

#[test]
fn master_ops_are_unaffected_by_visible_clipping_of_cache_fills() {
    let surface = app_surface_id(7);
    let fb = rect(10, 10, 40, 30);
    let layout = layout_with(vec![placement(surface, 7, 0, fb)]);
    let sizes = dst_size(&layout);
    let damage = DamageRegion::from_rect(rect(20, 15, 10, 10));
    let fill = DamageRegion::from_rect(fb);
    let without_cache = plan_blits(&layout, &damage, (100, 100), &sizes, &[], &[]);
    let with_cache = plan_blits(
        &layout,
        &damage,
        (100, 100),
        &sizes,
        &[],
        &[(surface, &fill)],
    );
    assert_eq!(without_cache, with_cache);
    assert_eq!(with_cache[0].ops.len(), 1);
    assert_eq!(with_cache[0].ops[0].source, BlitSource::Master);
}

#[test]
fn fully_occluded_cache_fill_survives_damage_and_expose() {
    let front = app_surface_id(1);
    let back = app_surface_id(2);
    let fb = rect(0, 0, 40, 30);
    let layout = layout_with(vec![placement(front, 1, 0, fb), placement(back, 2, 1, fb)]);
    let sizes = dst_size(&layout);
    let damage = DamageRegion::from_rect(fb);
    let fill = DamageRegion::from_rect(fb);
    let plan = plan_blits(
        &layout,
        &damage,
        (40, 30),
        &sizes,
        &[(back, fb)],
        &[(back, &fill)],
    );
    let entry = plan
        .iter()
        .find(|entry| entry.surface == back)
        .expect("back surface");
    assert!(entry.clears);
    assert_eq!(entry.ops.len(), 1);
    assert_eq!(entry.ops[0].source, BlitSource::Window(back));
    assert_eq!(entry.ops[0].src, rect(0, 0, 40, 30));
}

#[test]
fn plan_blits_supports_mac_desktop_surface() {
    let mut layout = layout_with(Vec::new());
    layout.view = StreamView::MacMode;
    layout.mac_desktop = Some(placement(MAC_DESKTOP_SURFACE_ID, 0, 0, rect(0, 0, 40, 30)));
    let damage = DamageRegion::from_rect(rect(5, 5, 10, 10));
    let plan = plan_blits(&layout, &damage, (40, 30), &|_| Some((40, 30)), &[], &[]);
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].surface, MAC_DESKTOP_SURFACE_ID);
    assert_eq!(plan[0].ops.len(), 1);
    assert_eq!(plan[0].ops[0].src, rect(5, 5, 10, 10));
    assert_eq!((plan[0].ops[0].dst_x, plan[0].ops[0].dst_y), (5, 5));
}

#[test]
fn copy_blit_copies_rows_and_masks_invalid_ops() {
    let mut source = vec![0_u8; 8 * 4 * 4];
    for y in 0..4_usize {
        for x in 0..8_usize {
            let offset = (y * 8 + x) * 4;
            source[offset..offset + 4].copy_from_slice(&[
                u8::try_from(y).unwrap(),
                u8::try_from(x).unwrap(),
                0x33,
                0xFF,
            ]);
        }
    }
    let op = BlitOp {
        source: BlitSource::Master,
        src_offset: 32 + 2 * 4,
        src_stride: 32,
        src: rect(2, 1, 3, 2),
        dst_x: 4,
        dst_y: 2,
        dst_stride: 40,
        rows: 2,
        row_bytes: 12,
        corners: None,
    };
    assert!(blit_in_bounds(&op, source.len(), 10 * 5 * 4));
    let mut dest = vec![0_u8; 10 * 5 * 4];
    copy_blit(&op, &source, &mut dest);
    for row in 0..2_usize {
        for col in 0..3_usize {
            let dst_off = ((2 + row) * 10 + 4 + col) * 4;
            let src_off = ((1 + row) * 8 + 2 + col) * 4;
            assert_eq!(&dest[dst_off..dst_off + 4], &source[src_off..src_off + 4]);
        }
    }
    assert_eq!(&dest[0..4], &[0, 0, 0, 0]);
    assert_eq!(&dest[(2 * 10 + 3) * 4..(2 * 10 + 3) * 4 + 4], &[0; 4]);
    assert_eq!(&dest[(2 * 10 + 7) * 4..(2 * 10 + 7) * 4 + 4], &[0; 4]);

    let mut invalid = Vec::new();
    let mut op_bad_src = op.clone();
    op_bad_src.src.y = 3;
    op_bad_src.src_offset = 3 * 32 + 2 * 4;
    invalid.push((op_bad_src, source.len(), dest.len()));
    let mut op_bad_dst = op.clone();
    op_bad_dst.dst_y = 4;
    invalid.push((op_bad_dst, source.len(), dest.len()));
    let mut op_bad_stride = op.clone();
    op_bad_stride.dst_stride = 12;
    invalid.push((op_bad_stride, source.len(), dest.len()));
    let mut op_bad_offset = op.clone();
    op_bad_offset.src_offset += 4;
    invalid.push((op_bad_offset, source.len(), dest.len()));
    let mut op_bad_rows = op.clone();
    op_bad_rows.rows = 3;
    invalid.push((op_bad_rows, source.len(), dest.len()));
    let mut op_bad_width = op.clone();
    op_bad_width.row_bytes = 8;
    invalid.push((op_bad_width, source.len(), dest.len()));
    let mut op_negative = op.clone();
    op_negative.src.x = -1;
    op_negative.src_offset = 32;
    invalid.push((op_negative, source.len(), dest.len()));
    let mut op_overflow = op.clone();
    op_overflow.src_stride = u32::MAX;
    op_overflow.src.y = 1_000_000;
    op_overflow.src_offset = 1_000_000usize.wrapping_mul(usize::try_from(u32::MAX).unwrap());
    invalid.push((op_overflow, source.len(), dest.len()));
    let mut op_small_src = op.clone();
    op_small_src.src = rect(2, 1, 8, 2);
    op_small_src.row_bytes = 32;
    invalid.push((op_small_src, source.len(), dest.len()));

    for (bad, src_len, dst_len) in invalid {
        assert!(!blit_in_bounds(&bad, src_len, dst_len), "{bad:?}");
        let mut untouched = vec![0xEE_u8; 10 * 5 * 4];
        copy_blit(&bad, &source, &mut untouched);
        assert!(untouched.iter().all(|&b| b == 0xEE), "{bad:?}");
    }
}

#[test]
fn copy_blit_with_corners_masks_destination_rectangle() {
    let width = 16_u16;
    let height = 16_u16;
    let source = master_fill(width, height, 0x42);
    let clip = CornerClip {
        radius_px: 6,
        style: CornerStyle::Circular,
    };
    let op = BlitOp {
        source: BlitSource::Master,
        src_offset: 0,
        src_stride: u32::from(width) * 4,
        src: rect(0, 0, i32::from(width), i32::from(height)),
        dst_x: 0,
        dst_y: 0,
        dst_stride: u32::from(width) * 4,
        rows: u32::from(height),
        row_bytes: u32::from(width) * 4,
        corners: Some(clip),
    };
    let mut dest = vec![0_u8; usize::from(width) * usize::from(height) * 4];
    copy_blit(&op, source.pixels(), &mut dest);
    let mask = corner_mask(u32::from(width), u32::from(height), clip);
    assert_eq!(mask[0], 0);
    assert_eq!(mask[(8 * 16 + 8) as usize], 255);
    assert_eq!(dst_pixel(&dest, u32::from(width), 0, 0), [0; 4]);
    assert_eq!(
        dst_pixel(&dest, u32::from(width), 8, 8),
        fb_pixel(&source, 8, 8)
    );
    let mut partial_seen = false;
    for y in 0..height {
        for x in 0..width {
            let coverage = mask[usize::from(y) * 16 + usize::from(x)];
            let dst = dst_pixel(&dest, u32::from(width), u32::from(x), u32::from(y));
            if coverage == 255 {
                assert_eq!(dst, fb_pixel(&source, x, y));
            } else if coverage == 0 {
                assert_eq!(dst, [0; 4]);
            } else {
                partial_seen = true;
                assert_ne!(dst, fb_pixel(&source, x, y));
            }
        }
    }
    assert!(partial_seen);
}

#[test]
fn corner_mask_public_behaviour() {
    let clip = CornerClip {
        radius_px: 8,
        style: CornerStyle::Continuous,
    };
    assert!(corner_mask(0, 10, clip).is_empty());
    assert!(corner_mask(10, 0, clip).is_empty());
    let mask = corner_mask(32, 32, clip);
    assert_eq!(mask.len(), 1024);
    assert_eq!(mask[0], 0);
    assert_eq!(mask[16 * 32 + 16], 255);
    for y in 0..32 {
        for x in 0..32 {
            assert_eq!(mask[y * 32 + x], mask[y * 32 + (31 - x)]);
            assert_eq!(mask[y * 32 + x], mask[(31 - y) * 32 + x]);
        }
    }
    let huge_radius = corner_mask(
        32,
        32,
        CornerClip {
            radius_px: 10_000,
            style: CornerStyle::Circular,
        },
    );
    assert_eq!(huge_radius.len(), 1024);
    assert_eq!(huge_radius[16 * 32 + 16], 255);
    let mut short = vec![1_u8; 8];
    apply_corner_mask(&mut short, 4, 4, clip);
    assert!(short.iter().all(|&b| b == 1));
    let mut pixels = vec![250_u8; 32 * 32 * 4];
    apply_corner_mask(&mut pixels, 32, 32, clip);
    assert_eq!(&pixels[0..4], &[0, 0, 0, 0]);
    let center = (16 * 32 + 16) * 4;
    assert_eq!(&pixels[center..center + 4], &[250, 250, 250, 250]);
}

#[test]
fn frame_set_source_lookup() {
    let master = Arc::new(Mutex::new(FrameBuffer::new(4, 4)));
    let cache_one = Arc::new(Mutex::new(FrameBuffer::new(2, 2)));
    let cache_two = Arc::new(Mutex::new(FrameBuffer::new(3, 3)));
    let set = FrameSet::new(
        Arc::clone(&master),
        vec![
            (app_surface_id(1), cache_one),
            (app_surface_id(2), cache_two),
        ],
    );
    assert!(Arc::ptr_eq(set.master(), &master));
    let source = set.source(BlitSource::Master).unwrap();
    assert!(Arc::ptr_eq(source, &master));
    let one = set.source(BlitSource::Window(app_surface_id(1))).unwrap();
    assert_eq!(one.lock().unwrap().dims(), (2, 2));
    let two = set.source(BlitSource::Window(app_surface_id(2))).unwrap();
    assert_eq!(two.lock().unwrap().dims(), (3, 3));
    assert!(set.source(BlitSource::Window(app_surface_id(3))).is_none());
}

fn rect_strategy() -> impl Strategy<Value = Rect> {
    (-10_i32..40, -10_i32..30, 1_i32..20, 1_i32..16).prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
}

fn damage_strategy() -> impl Strategy<Value = DamageRegion> {
    prop::collection::vec(rect_strategy(), 0..8).prop_map(|rects| {
        let mut region = DamageRegion::empty();
        for rect in rects {
            region.add(rect);
        }
        region
    })
}

proptest! {
    #[test]
    fn plan_blits_invariants_and_roundtrip(
        window_rects in prop::collection::vec((0_i32..24, 0_i32..18, 1_i32..16, 1_i32..12), 1..5),
        damage in damage_strategy(),
        expose_idx in prop::option::of(0_usize..4),
        master_w in 20_u16..40,
        master_h in 18_u16..32,
        use_cache in any::<bool>(),
    ) {
        let surfaces: Vec<SurfaceId> = (0..window_rects.len()).map(|i| app_surface_id(u32::try_from(i).unwrap() + 1)).collect();
        let layout = layout_with(
            window_rects
                .iter()
                .enumerate()
                .filter_map(|(index, &(x, y, w, h))| {
                    let mw = i32::from(master_w);
                    let mh = i32::from(master_h);
                    if x < 0 || y < 0 || x >= mw || y >= mh {
                        return None;
                    }
                    let fb = Rect::new(x, y, w.min(mw - x), h.min(mh - y))
                        .intersection(Rect::new(0, 0, mw, mh));
                    if fb.is_empty() {
                        return None;
                    }
                    Some(placement(
                        surfaces[index],
                        u32::try_from(index).unwrap() + 1,
                        u32::try_from(index).unwrap(),
                        fb,
                    ))
                })
                .collect(),
        );
        let sizes = dst_size(&layout);
        let expose_rect = rect(0, 0, i32::from(master_w), i32::from(master_h));
        let expose: Vec<(SurfaceId, Rect)> = match (
            expose_idx.and_then(|index| layout.placements.get(index % layout.placements.len().max(1))),
            expose_idx,
        ) {
            (Some(placement), Some(_)) => vec![(placement.surface, expose_rect)],
            _ => Vec::new(),
        };
        let master = master_fill(master_w, master_h, 0x11);
        let master_len = master.byte_len();
        let mut fill_region = DamageRegion::empty();
        if use_cache {
            fill_region.add(rect(0, 0, i32::from(master_w), i32::from(master_h)));
        }
        let cache_placement = layout.placements.first();
        let cache_fills: Vec<(SurfaceId, &DamageRegion)> = match cache_placement {
            Some(placement) if use_cache => vec![(placement.surface, &fill_region)],
            _ => Vec::new(),
        };
        let cache_disabled = master_fill(0, 0, 0x77);
        let cache_frame = match cache_placement {
            Some(placement) if use_cache => master_fill(
                u16::try_from(placement.fb_rect.w).unwrap(),
                u16::try_from(placement.fb_rect.h).unwrap(),
                0x77,
            ),
            _ => cache_disabled,
        };
        let plan = plan_blits(&layout, &damage, (master_w, master_h), &sizes, &expose, &cache_fills);
        let again = plan_blits(&layout, &damage, (master_w, master_h), &sizes, &expose, &cache_fills);
        prop_assert_eq!(&plan, &again);
        prop_assert!(plan.windows(2).all(|pair| pair[0].surface < pair[1].surface));
        for entry in &plan {
            prop_assert!(entry.ops.len() <= 16);
            prop_assert!(!entry.ops.is_empty() || entry.clears);
            let ordered = entry.ops.windows(2).all(|pair| {
                (pair[0].dst_y, pair[0].dst_x) <= (pair[1].dst_y, pair[1].dst_x)
            });
            prop_assert!(ordered);
            let Some(placement) = layout.placements.iter().find(|p| p.surface == entry.surface) else {
                prop_assert_eq!(entry.surface, MAC_DESKTOP_SURFACE_ID);
                continue;
            };
            let Some((dst_w, dst_h)) = sizes(entry.surface) else { prop_assert!(false); continue; };
            let visible = visible_fb_region(&layout, entry.surface);
            let mut master_dst = Vec::new();
            let mut cache_dst = Vec::new();
            for op in &entry.ops {
                let src_len = match op.source {
                    BlitSource::Master => master_len,
                    BlitSource::Window(surface) => {
                        prop_assert_eq!(surface, entry.surface);
                        cache_frame.byte_len()
                    }
                };
                prop_assert!(blit_in_bounds(op, src_len, usize::try_from(dst_w).unwrap() * usize::try_from(dst_h).unwrap() * 4));
                prop_assert_eq!(op.corners, None);
                prop_assert_eq!(op.rows, u32::try_from(op.src.h).unwrap());
                prop_assert_eq!(op.row_bytes, u32::try_from(op.src.w).unwrap() * 4);
                let dst_rect = rect(
                    i32::try_from(op.dst_x).unwrap(),
                    i32::try_from(op.dst_y).unwrap(),
                    op.src.w,
                    op.src.h,
                );
                prop_assert!(dst_rect.right() <= i32::try_from(dst_w).unwrap());
                prop_assert!(dst_rect.bottom() <= i32::try_from(dst_h).unwrap());
                match op.source {
                    BlitSource::Master => {
                        let master_rect = rect(op.src.x, op.src.y, op.src.w, op.src.h);
                        prop_assert!(master_rect.right() <= i32::from(master_w));
                        prop_assert!(master_rect.bottom() <= i32::from(master_h));
                        prop_assert!(placement.fb_rect.intersection(master_rect) == master_rect);
                        for y in master_rect.y..master_rect.bottom() {
                            for x in master_rect.x..master_rect.right() {
                                prop_assert!(visible.contains_point(x, y));
                            }
                        }
                        master_dst.push(dst_rect);
                    }
                    BlitSource::Window(_) => {
                        let local = rect(op.src.x, op.src.y, op.src.w, op.src.h);
                        prop_assert!(i32::try_from(op.src_stride).unwrap() == placement.fb_rect.w * 4);
                        prop_assert!(local.right() <= placement.fb_rect.w);
                        prop_assert!(local.bottom() <= placement.fb_rect.h);
                        let master_rect = rect(
                            placement.fb_rect.x + local.x,
                            placement.fb_rect.y + local.y,
                            local.w,
                            local.h,
                        );
                        for y in master_rect.y..master_rect.bottom() {
                            for x in master_rect.x..master_rect.right() {
                                prop_assert!(!visible.contains_point(x, y));
                            }
                        }
                        cache_dst.push(dst_rect);
                    }
                }
            }
            for rect_a in &cache_dst {
                for rect_b in &master_dst {
                    prop_assert!(rect_a.intersection(*rect_b).is_empty());
                }
            }
            for (i, rect_a) in cache_dst.iter().enumerate() {
                for rect_b in cache_dst.iter().skip(i + 1) {
                    prop_assert!(rect_a.intersection(*rect_b).is_empty());
                }
            }
            // Apply every op and check that copied pixels come from the right source location.
            let dst_len = usize::try_from(dst_w).unwrap() * usize::try_from(dst_h).unwrap() * 4;
            let mut dest = vec![0_u8; dst_len];
            for op in &entry.ops {
                match op.source {
                    BlitSource::Master => copy_blit(op, master.pixels(), &mut dest),
                    BlitSource::Window(_) => copy_blit(op, cache_frame.pixels(), &mut dest),
                }
            }
            let stride = usize::try_from(dst_w).unwrap() * 4;
            for op in &entry.ops {
                let source_fb = match op.source {
                    BlitSource::Master => &master,
                    BlitSource::Window(_) => &cache_frame,
                };
                for row in 0..op.rows {
                    for col in 0..(op.row_bytes / 4) {
                        let dx = op.dst_x + col;
                        let dy = op.dst_y + row;
                        let expected = fb_pixel(
                            source_fb,
                            u16::try_from(op.src.x + i32::try_from(col).unwrap()).unwrap(),
                            u16::try_from(op.src.y + i32::try_from(row).unwrap()).unwrap(),
                        );
                        let offset = usize::try_from(dy).unwrap() * stride
                            + usize::try_from(dx).unwrap() * 4;
                        prop_assert_eq!(&dest[offset..offset + 4], &expected);
                    }
                }
            }
            // Pixels outside all ops stayed untouched.
            let mut covered = vec![0_u8; usize::try_from(dst_w).unwrap() * usize::try_from(dst_h).unwrap()];
            for op in &entry.ops {
                for row in 0..op.rows {
                    for col in 0..(op.row_bytes / 4) {
                        let index = usize::try_from(op.dst_y + row).unwrap() * usize::try_from(dst_w).unwrap()
                            + usize::try_from(op.dst_x + col).unwrap();
                        covered[index] += 1;
                    }
                }
            }
            for y in 0..dst_h {
                for x in 0..dst_w {
                    let index = usize::try_from(y * dst_w + x).unwrap();
                    if covered[index] == 0 {
                        let offset = index * 4;
                        prop_assert_eq!(&dest[offset..offset + 4], &[0, 0, 0, 0]);
                    }
                }
            }
        }
    }

    #[test]
    fn copy_blit_valid_ops_roundtrip(
        src_w in 1_u16..24,
        src_h in 1_u16..20,
        dst_w in 1_u16..28,
        dst_h in 1_u16..24,
        x in 0_u16..16,
        y in 0_u16..12,
        w in 1_u16..8,
        h in 1_u16..8,
        dst_x in 0_u16..16,
        dst_y in 0_u16..12,
    ) {
        let x = x.min(src_w.saturating_sub(1));
        let y = y.min(src_h.saturating_sub(1));
        let w = w.min(src_w - x);
        let h = h.min(src_h - y);
        let dst_x = dst_x.min(dst_w.saturating_sub(1));
        let dst_y = dst_y.min(dst_h.saturating_sub(1));
        let w = w.min(dst_w - dst_x);
        let h = h.min(dst_h - dst_y);
        if w == 0 || h == 0 {
            return Ok(());
        }
        let source = master_fill(src_w, src_h, 0x21);
        let mut dest = vec![0xCC_u8; usize::from(dst_w) * usize::from(dst_h) * 4];
        let op = BlitOp {
            source: BlitSource::Master,
            src_offset: usize::from(y) * usize::from(src_w) * 4 + usize::from(x) * 4,
            src_stride: u32::from(src_w) * 4,
            src: rect(i32::from(x), i32::from(y), i32::from(w), i32::from(h)),
            dst_x: u32::from(dst_x),
            dst_y: u32::from(dst_y),
            dst_stride: u32::from(dst_w) * 4,
            rows: u32::from(h),
            row_bytes: u32::from(w) * 4,
            corners: None,
        };
        prop_assert!(blit_in_bounds(&op, source.byte_len(), dest.len()));
        copy_blit(&op, source.pixels(), &mut dest);
        for row in 0..h {
            for col in 0..w {
                let expected = fb_pixel(&source, x + col, y + row);
                prop_assert_eq!(dst_pixel(&dest, u32::from(dst_w), u32::from(dst_x + col), u32::from(dst_y + row)), expected);
            }
        }
    }
}
