//! Live-resize presentation tests: the resized surface keeps its old buffer
//! anchored until bounds are quiet and a fresh frame arrives, then rebuilds
//! from the new crop while background surfaces stay frozen.

use std::time::Duration;

use reims_platform::present::{PresentPlan, SurfaceBlits};
use reims_stream::blit::BlitSource;
use reims_stream::types::{Rect, app_surface_id};

use super::harness::{
    FakeRfbAuth, Rig, app_window, placement, placements_with_surface, snapshot_with,
};

const T: Duration = Duration::from_secs(5);

fn presentation_snapshot(
    seq: u64,
    windows: Vec<reims_stream::types::WindowInfo>,
    front_pid: Option<i32>,
) -> reims_stream::types::WindowSnapshot {
    let mut snapshot = snapshot_with(seq, windows);
    snapshot.front_pid = front_pid;
    snapshot
}

fn blits_of(plan: &PresentPlan, surface: u64) -> Option<&SurfaceBlits> {
    plan.blits.iter().find(|blits| blits.surface == surface)
}

fn op_dst_rect(blits: &SurfaceBlits) -> Vec<(BlitSource, Rect)> {
    blits
        .ops
        .iter()
        .map(|op| {
            (
                op.source,
                Rect::new(
                    i32::try_from(op.dst_x).expect("dst_x"),
                    i32::try_from(op.dst_y).expect("dst_y"),
                    i32::try_from(op.row_bytes / 4).expect("width"),
                    i32::try_from(op.rows).expect("height"),
                ),
            )
        })
        .collect()
}

fn master_ops_cover(blits: &SurfaceBlits, rect: Rect) -> bool {
    let master: Vec<Rect> = op_dst_rect(blits)
        .into_iter()
        .filter_map(|(source, rect)| (source == BlitSource::Master).then_some(rect))
        .collect();
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            if !master.iter().any(|rect| rect.contains(x, y)) {
                return false;
            }
        }
    }
    true
}

#[test]
fn active_resize_live_frames_rebuild_after_bounds_quiet() {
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
    rig.backend
        .send_event(reims_platform::present::PresentEvent::ResizeActive {
            surface,
            active: true,
        });
    let live_rect = Rect::new(100, 80, 520, 340);
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 100, 80, 520, 340)],
        Some(501),
    ));
    let live = rig
        .backend
        .wait_present(Duration::from_millis(80), |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == live_rect)
        })
        .expect("live resize geometry");
    assert!(
        blits_of(&live, surface).is_none(),
        "the old buffer stays anchored until bounds are quiet and a fresh frame arrived"
    );
    rig.rfb.queue_update(13, 5, 4, 4, 0xCC);
    let rebuilt = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > live.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == live_rect)
                && blits_of(plan, surface).is_some_and(|blits| {
                    let placement = placement(plan, surface).expect("placement");
                    blits.clears
                        && master_ops_cover(
                            blits,
                            Rect::new(0, 0, placement.fb_rect.w, placement.fb_rect.h),
                        )
                })
        })
        .expect("live resize rebuilds from a fresh frame after bounds quiet");
    rig.backend
        .send_event(reims_platform::present::PresentEvent::ResizeActive {
            surface,
            active: false,
        });
    rig.backend
        .send_event(reims_platform::present::PresentEvent::GeometrySettled { surface });
    rig.rfb.queue_update(20, 8, 4, 4, 0xDD);
    let live_after = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > rebuilt.revision
                && blits_of(plan, surface).is_some_and(|blits| !blits.ops.is_empty())
        })
        .expect("the resized surface keeps streaming while background resync is pending");
    assert!(blits_of(&live_after, surface).is_some());
    rig.shutdown();
}

#[test]
fn active_resize_streams_resized_surface_while_background_stays_frozen() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let resized = app_surface_id(42);
    let background = app_surface_id(43);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, 100, 80, 400, 300),
            app_window(43, 560, 120, 360, 280),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, resized) && placements_with_surface(plan, background)
        })
        .expect("initial plan");
    rig.backend
        .send_event(reims_platform::present::PresentEvent::ResizeActive {
            surface: resized,
            active: true,
        });
    let live_rect = Rect::new(100, 80, 520, 340);
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(42, 100, 80, 520, 340),
            app_window(43, 560, 120, 360, 280),
        ],
        Some(501),
    ));
    rig.rfb.queue_update(13, 5, 4, 4, 0xCC);
    let rebuilt = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, resized).is_some_and(|p| p.visible_rect == live_rect)
                && blits_of(plan, resized).is_some_and(|blits| {
                    let placement = placement(plan, resized).expect("placement");
                    blits.clears
                        && master_ops_cover(
                            blits,
                            Rect::new(0, 0, placement.fb_rect.w, placement.fb_rect.h),
                        )
                })
        })
        .expect("resized surface rebuilds from a fresh frame after bounds quiet");
    assert!(
        blits_of(&rebuilt, background).is_none(),
        "background surfaces stay frozen during a live resize"
    );
    // New damage in both the resized window and the background window: only
    // the resized window may stream frames while the drag is active.
    rig.rfb.queue_update(200, 160, 120, 100, 0xDD);
    rig.rfb.queue_update(600, 160, 120, 100, 0xEE);
    let live = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > rebuilt.revision
                && blits_of(plan, resized).is_some_and(|blits| !blits.ops.is_empty())
        })
        .expect("resized surface streams live frames during the drag");
    assert!(blits_of(&live, resized).is_some());
    assert!(
        blits_of(&live, background).is_none(),
        "background window blits must stay frozen until the post-drop resync"
    );
    rig.shutdown();
}
