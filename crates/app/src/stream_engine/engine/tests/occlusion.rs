//! Occlusion-cache presentation tests: clean fills, damage and geometry
//! invalidation and pending-capture confirmation.

use std::time::Duration;

use reims_platform::present::{PresentPlan, SurfaceBlits};
use reims_stream::blit::BlitSource;
use reims_stream::types::{Rect, WindowInfo, app_surface_id};

use super::harness::{
    FakeRfbAuth, Rig, app_window, placement, placements_with_surface, snapshot_with,
};
use crate::stream_engine::engine::WindowUpdate;

const T: Duration = Duration::from_secs(5);

fn presentation_snapshot(
    seq: u64,
    windows: Vec<WindowInfo>,
    front_pid: Option<i32>,
) -> reims_stream::types::WindowSnapshot {
    let mut snapshot = snapshot_with(seq, windows);
    snapshot.front_pid = front_pid;
    snapshot
}

fn send_heartbeat(rig: &Rig) {
    let _ = rig.windows.send(WindowUpdate {
        revision: 0,
        snapshot: None,
        snapshot_changed: false,
        event: None,
    });
    // Confirmation has no observable present by itself; give the engine tick
    // time to promote the pending capture before the next step.
    std::thread::sleep(Duration::from_millis(120));
}

fn blits_of(plan: &PresentPlan, surface: u64) -> Option<&SurfaceBlits> {
    plan.blits.iter().find(|blits| blits.surface == surface)
}

fn op_rects(blits: &SurfaceBlits, source: BlitSource) -> Vec<Rect> {
    blits
        .ops
        .iter()
        .filter(|op| op.source == source)
        .map(|op| {
            Rect::new(
                i32::try_from(op.dst_x).expect("dst_x"),
                i32::try_from(op.dst_y).expect("dst_y"),
                i32::try_from(op.row_bytes / 4).expect("width"),
                i32::try_from(op.rows).expect("height"),
            )
        })
        .collect()
}

fn rect_covered(rects: &[Rect], width: i32, height: i32) -> bool {
    let mut covered = vec![false; usize::try_from(width * height).expect("area")];
    for rect in rects {
        for y in rect.y.max(0)..rect.bottom().min(height) {
            for x in rect.x.max(0)..rect.right().min(width) {
                covered[usize::try_from(y * width + x).expect("index")] = true;
            }
        }
    }
    covered.into_iter().all(|pixel| pixel)
}

#[test]
fn later_damage_in_another_window_never_uses_cache_ops_or_rewrites_the_first() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let first = app_surface_id(42);
    let second = app_surface_id(43);
    let snapshot = presentation_snapshot(
        1,
        vec![
            app_window(42, 100, 80, 400, 300),
            app_window(43, 600, 200, 300, 200),
        ],
        Some(501),
    );
    rig.windows.send_snapshot(snapshot);
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, first) && placements_with_surface(plan, second)
        })
        .expect("initial plan");

    send_heartbeat(&rig);
    assert_eq!(
        rig.backend.last_present().expect("plan").revision,
        initial.revision,
        "confirmation alone must not emit a present"
    );

    rig.rfb.queue_update(6, 6, 6, 6, 0xAA);
    let first_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && blits_of(plan, first).is_some_and(|blits| !blits.ops.is_empty())
        })
        .expect("plan with first-window damage");
    let damaged = Rect::new(6, 6, 6, 6);
    for blits in &first_plan.blits {
        assert!(
            blits.ops.iter().all(|op| op.source == BlitSource::Master),
            "damage-driven plans must not use cache ops"
        );
        for rect in op_rects(blits, BlitSource::Window(blits.surface)) {
            assert!(
                rect.intersection(damaged).is_empty(),
                "cache fill must never overlap damaged pixels"
            );
        }
    }

    rig.rfb.queue_update(29, 13, 4, 4, 0xBB);
    let second_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > first_plan.revision
                && blits_of(plan, second).is_some_and(|blits| !blits.ops.is_empty())
        })
        .expect("plan with second-window damage");
    for blits in &second_plan.blits {
        assert!(
            blits.ops.iter().all(|op| op.source == BlitSource::Master),
            "no window cache ops may be planned"
        );
    }
    if let Some(first_blits) = blits_of(&second_plan, first) {
        assert!(
            first_blits.ops.is_empty(),
            "damage in another window must not rewrite the first window"
        );
        assert!(!first_blits.clears);
    }
    rig.shutdown();
}

#[test]
fn covered_part_of_a_window_is_filled_from_confirmed_clean_cache() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let back = app_surface_id(42);
    let front = app_surface_id(43);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, back))
        .expect("initial plan");
    let back_fb = placement(&initial, back).expect("back placement").fb_rect;

    send_heartbeat(&rig);

    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(43, 150, 100, 200, 150),
            app_window(42, 100, 80, 400, 300),
        ],
        Some(501),
    ));
    let covered = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placements_with_surface(plan, front)
                && blits_of(plan, back).is_some_and(|blits| {
                    blits
                        .ops
                        .iter()
                        .any(|op| op.source == BlitSource::Window(back))
                })
        })
        .expect("covered plan fills the hidden part from clean");
    let front_fb = placement(&covered, front).expect("front placement").fb_rect;
    let overlap = front_fb.intersection(back_fb);
    assert!(!overlap.is_empty(), "front window covers part of back");
    let back_blits = blits_of(&covered, back).expect("back blits");
    let all_ops = op_rects(back_blits, BlitSource::Master)
        .into_iter()
        .chain(op_rects(back_blits, BlitSource::Window(back)))
        .collect::<Vec<_>>();
    assert!(
        rect_covered(&all_ops, back_fb.w, back_fb.h),
        "master ops plus cache fills must cover the whole window frame"
    );
    assert!(back_blits.clears, "a complete frame may clear");
    let cache_ops = op_rects(back_blits, BlitSource::Window(back));
    let overlap_local = Rect::new(
        overlap.x - back_fb.x,
        overlap.y - back_fb.y,
        overlap.w,
        overlap.h,
    );
    for y in overlap_local.y..overlap_local.bottom() {
        for x in overlap_local.x..overlap_local.right() {
            assert!(
                cache_ops.iter().any(|rect| rect.contains(x, y)),
                "covered pixel ({x},{y}) must come from back clean cache"
            );
        }
    }
    rig.shutdown();
}

#[test]
fn damage_invalidates_clean_and_stack_change_drops_pending_capture() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let back = app_surface_id(42);
    let front = app_surface_id(43);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, back))
        .expect("initial plan");
    let back_fb = placement(&initial, back).expect("back placement").fb_rect;
    send_heartbeat(&rig);

    let damaged = Rect::new(10, 8, 4, 4);
    assert!(back_fb.intersection(damaged) == damaged);
    rig.rfb.queue_update(10, 8, 4, 4, 0xCC);
    let damage_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && blits_of(plan, back).is_some_and(|blits| {
                    blits.ops.iter().any(|op| {
                        op.source == BlitSource::Master && op.src.intersection(damaged) == damaged
                    })
                })
        })
        .expect("damage plan");
    assert!(
        blits_of(&damage_plan, back)
            .expect("back blits")
            .ops
            .iter()
            .all(|op| op.source == BlitSource::Master),
        "damage is copied from master"
    );

    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(43, 130, 90, 160, 120),
            app_window(42, 100, 80, 400, 300),
        ],
        Some(501),
    ));
    let stack_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > damage_plan.revision
                && placements_with_surface(plan, front)
                && blits_of(plan, back).is_some()
        })
        .expect("stack change plan");
    let back_blits = blits_of(&stack_plan, back).expect("back blits");
    let damaged_local = Rect::new(
        damaged.x - back_fb.x,
        damaged.y - back_fb.y,
        damaged.w,
        damaged.h,
    );
    for rect in op_rects(back_blits, BlitSource::Window(back)) {
        assert!(
            rect.intersection(damaged_local).is_empty(),
            "invalidated damage region must not be served from clean"
        );
    }
    assert!(
        !back_blits.clears,
        "incomplete coverage after damage invalidation must not clear to black"
    );
    rig.shutdown();
}

#[test]
fn cover_change_with_the_same_window_list_drops_pending_capture() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let back = app_surface_id(42);
    let cover = app_surface_id(43);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(43, 600, 200, 200, 150),
            app_window(42, 100, 80, 400, 300),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, back) && placements_with_surface(plan, cover)
        })
        .expect("initial plan");

    // The same windows reorder no ids; only the cover moves over the back.
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(43, 150, 100, 200, 150),
            app_window(42, 100, 80, 400, 300),
        ],
        Some(501),
    ));
    send_heartbeat(&rig);

    // Adding a new window forces a full redraw; the back window has no clean
    // cache because its pre-cover pending capture was dropped.
    let extra = app_surface_id(44);
    rig.windows.send_snapshot(presentation_snapshot(
        3,
        vec![
            app_window(44, 900, 500, 120, 100),
            app_window(43, 150, 100, 200, 150),
            app_window(42, 100, 80, 400, 300),
        ],
        Some(501),
    ));
    let redraw = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placements_with_surface(plan, extra)
                && blits_of(plan, back).is_some()
        })
        .expect("full redraw plan");
    let back_blits = blits_of(&redraw, back).expect("back blits");
    assert!(
        op_rects(back_blits, BlitSource::Window(back)).is_empty(),
        "pending capture from before the cover change must not become clean"
    );
    rig.shutdown();
}

#[test]
fn geometry_change_invalidates_cached_window_frame() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    send_heartbeat(&rig);

    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 260, 80, 400, 300)],
        Some(501),
    ));
    let moved = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect.x == 260)
        })
        .expect("moved placement");
    let moved_blits = blits_of(&moved, surface).expect("moved blits");
    assert!(moved_blits.clears, "moved surface is exposed");
    assert!(
        moved_blits
            .ops
            .iter()
            .all(|op| op.source == BlitSource::Master),
        "geometry change must invalidate the old cached frame"
    );
    rig.shutdown();
}
