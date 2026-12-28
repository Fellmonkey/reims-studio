//! Follow-up presentation tests: reveal exposes, settled occlusion captures,
//! guest-absolute pointer moves, live resize geometry and zoom click routing.

use std::time::Duration;

use reims_platform::present::{PresentEvent, PresentPlan, SurfaceBlits};
use reims_stream::blit::BlitSource;
use reims_stream::input::{HostInputEvent, HostKey, PointerButton, TabletMapper};
use reims_stream::types::{Rect, Size, WindowInfo, app_surface_id};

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

fn cache_ops_intersect(blits: &SurfaceBlits, surface: u64, rect: Rect) -> bool {
    op_dst_rect(blits).into_iter().any(|(source, dst)| {
        source == BlitSource::Window(surface) && !dst.intersection(rect).is_empty()
    })
}

#[test]
fn zoom_like_grow_and_restore_repaints_the_back_window_from_master() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let front = app_surface_id(42);
    let back = app_surface_id(43);
    let small = Rect::new(0, 0, 360, 450);
    let full = Rect::new(0, 0, 1440, 900);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, small.x, small.y, small.w, small.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, front) && placements_with_surface(plan, back)
        })
        .expect("initial plan");
    send_heartbeat(&rig);
    std::thread::sleep(Duration::from_millis(120));
    let back_fb = placement(&initial, back).expect("back placement").fb_rect;
    assert_eq!(back_fb, Rect::new(0, 0, 64, 48));

    // Grow the front window to cover the whole display.
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(42, full.x, full.y, full.w, full.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let grown = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, front).is_some_and(|p| p.visible_rect == full)
        })
        .expect("grown plan");
    assert!(
        blits_of(&grown, back).is_none_or(|blits| blits.ops.is_empty()),
        "a fully covered back window must not be repainted"
    );
    send_heartbeat(&rig);
    std::thread::sleep(Duration::from_millis(120));

    // Restore the front window without any new RFB damage: the revealed back
    // window must be repainted from the current master framebuffer.
    rig.windows.send_snapshot(presentation_snapshot(
        3,
        vec![
            app_window(42, small.x, small.y, small.w, small.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let restored = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > grown.revision
                && placement(plan, front).is_some_and(|p| p.visible_rect == small)
        })
        .expect("restored plan");
    let back_blits = blits_of(&restored, back).expect("restored back blits");
    let front_fb = placement(&restored, front)
        .expect("front placement")
        .fb_rect;
    let visible = Rect::new(0, 0, back_fb.w, back_fb.h);
    // The restored visible part of the back window is its frame minus the
    // small front rectangle.
    let covered = Rect::new(0, 0, front_fb.w, front_fb.h);
    for y in visible.y..visible.bottom() {
        for x in visible.x..visible.right() {
            if covered.contains(x, y) {
                continue;
            }
            let covered_by_master = op_dst_rect(back_blits)
                .into_iter()
                .any(|(source, rect)| source == BlitSource::Master && rect.contains(x, y));
            assert!(
                covered_by_master,
                "revealed back pixel ({x},{y}) must be repainted from master"
            );
        }
    }
    rig.shutdown();
}

#[test]
fn visible_growth_reveal_exposes_without_new_damage() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let front = app_surface_id(42);
    let back = app_surface_id(43);
    let start = Rect::new(0, 0, 360, 450);
    let moved = Rect::new(1080, 450, 360, 450);
    let full = Rect::new(0, 0, 1440, 900);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, start.x, start.y, start.w, start.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, front) && placements_with_surface(plan, back)
        })
        .expect("initial plan");
    send_heartbeat(&rig);
    std::thread::sleep(Duration::from_millis(120));
    let revealed = Rect::new(0, 0, 16, 24);
    assert_eq!(
        placement(&initial, front).expect("front placement").fb_rect,
        revealed
    );

    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(42, moved.x, moved.y, moved.w, moved.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let reveal_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, front).is_some_and(|p| p.visible_rect == moved)
        })
        .expect("front moved plan");
    let back_blits = blits_of(&reveal_plan, back).expect("revealed back blits");
    assert!(
        master_ops_cover(back_blits, revealed),
        "revealed pixels must be copied from master without new RFB damage"
    );
    rig.shutdown();
}

#[test]
fn zoom_animation_holds_geometry_and_requests_full_resync() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let front = app_surface_id(42);
    let back = app_surface_id(43);
    let small = Rect::new(0, 0, 360, 450);
    let full = Rect::new(0, 0, 1440, 900);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, small.x, small.y, small.w, small.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, front) && placements_with_surface(plan, back)
        })
        .expect("initial plan");
    send_heartbeat(&rig);
    std::thread::sleep(Duration::from_millis(120));
    let requests_before = rig.rfb.full_requests();

    // Zoom animation frames change the front bounds faster than the settle
    // guard: the layout stays on the old placement and all blits stay frozen.
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(42, 0, 0, 720, 600),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(30));
    rig.windows.send_snapshot(presentation_snapshot(
        3,
        vec![
            app_window(42, full.x, full.y, full.w, full.h),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(40));
    let held = rig.backend.last_present().expect("held plan");
    assert!(
        held.revision == initial.revision
            || placement(&held, front).is_some_and(|p| p.visible_rect == small),
        "zoom animation must not jump the layout before settling"
    );
    assert!(
        held.blits.iter().all(|blits| blits.ops.is_empty()),
        "geometry animation freezes all surface blits"
    );

    let grown = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, front).is_some_and(|p| p.visible_rect == full)
        })
        .expect("zoomed placement after settle and resync");
    assert!(
        rig.rfb.full_requests() > requests_before,
        "settled geometry requests a fresh full frame"
    );
    let front_placement = placement(&grown, front).expect("zoomed front placement");
    let front_dib = Rect::new(0, 0, front_placement.fb_rect.w, front_placement.fb_rect.h);
    assert!(master_ops_cover(
        blits_of(&grown, front).expect("zoomed front blits"),
        front_dib
    ));
    assert!(
        blits_of(&grown, back).is_none_or(|blits| blits.ops.is_empty()),
        "fully covered back window must not receive stale blits"
    );
    rig.shutdown();
}

#[test]
fn geometry_resync_waits_for_continuous_frames_to_quiet() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    let old = Rect::new(100, 80, 400, 300);
    let moved = Rect::new(360, 80, 400, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, old.x, old.y, old.w, old.h)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, moved.x, moved.y, moved.w, moved.h)],
        Some(501),
    ));
    // Continuous damage frames during an animation keep the layout held even
    // after the settle timer and fallback deadline; the master has not
    // stopped changing yet.
    for _ in 0..9 {
        rig.rfb.queue_update(10, 10, 4, 4, 0xCC);
        std::thread::sleep(Duration::from_millis(40));
    }
    let held = rig.backend.last_present().expect("held plan");
    assert!(
        held.revision == initial.revision
            || placement(&held, surface).is_some_and(|p| p.visible_rect == old),
        "continuous frame damage must keep the geometry held"
    );
    let settled = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == moved)
        })
        .expect("resync applies after frames stop arriving");
    assert!(blits_of(&settled, surface).is_some());
    rig.shutdown();
}

#[test]
fn held_geometry_blocks_occlusion_captures_and_confirmation() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let front = app_surface_id(42);
    let back = app_surface_id(43);
    let blocker = app_surface_id(44);
    let full = Rect::new(0, 0, 1440, 900);
    let first_change = Rect::new(0, 0, 360, 700);
    let second_change = Rect::new(0, 0, 360, 720);
    let damage_fb = Rect::new(48, 0, 8, 8);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, 0, 0, 360, 450),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, front) && placements_with_surface(plan, back)
        })
        .expect("initial plan");
    send_heartbeat(&rig);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(
        placement(&initial, back).expect("back placement").fb_rect,
        Rect::new(0, 0, 64, 48)
    );

    // Start a held geometry change for the front window.
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(
                42,
                first_change.x,
                first_change.y,
                first_change.w,
                first_change.h,
            ),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(30));
    // Damage in a visible part of the back window outside the pending front
    // target, then reset the settle timer with a second geometry target.
    rig.rfb.queue_update(48, 0, 8, 8, 0xEE);
    rig.windows.send_snapshot(presentation_snapshot(
        3,
        vec![
            app_window(
                42,
                second_change.x,
                second_change.y,
                second_change.w,
                second_change.h,
            ),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    // A feed update while the geometry is still held must not promote the
    // capture of the held layout into clean pixels, and the damage presented
    // during the hold must not blit stale master pixels into the back window.
    send_heartbeat(&rig);
    std::thread::sleep(Duration::from_millis(20));
    let damage_plan = rig
        .backend
        .wait_present(T, |plan| plan.revision > initial.revision)
        .expect("plan while geometry is held");
    assert_eq!(
        placement(&damage_plan, front)
            .expect("front placement")
            .visible_rect,
        Rect::new(0, 0, 360, 450),
        "front geometry must still be held while the damage is presented"
    );
    assert!(
        blits_of(&damage_plan, back).is_none_or(|blits| blits.ops.is_empty()),
        "held geometry freezes surface blits until the resync"
    );

    let settled = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, front).is_some_and(|p| p.visible_rect == second_change)
        })
        .expect("settled geometry plan");
    let settled_placement = placement(&settled, front).expect("settled front placement");
    let settled_dib = Rect::new(
        0,
        0,
        settled_placement.fb_rect.w,
        settled_placement.fb_rect.h,
    );
    assert!(master_ops_cover(
        blits_of(&settled, front).expect("settled front blits"),
        settled_dib
    ));

    // Add a new window covering the damaged area: the redrawn back window
    // must not fill it from a polluted cache.
    let cover = Rect::new(1080, 0, 360, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        4,
        vec![
            app_window(44, cover.x, cover.y, cover.w, cover.h),
            app_window(
                42,
                second_change.x,
                second_change.y,
                second_change.w,
                second_change.h,
            ),
            app_window(43, full.x, full.y, full.w, full.h),
        ],
        Some(501),
    ));
    let redraw = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, blocker) && placements_with_surface(plan, back)
        })
        .expect("stack redraw plan");
    let back_blits = blits_of(&redraw, back).expect("back blits");
    assert!(
        !cache_ops_intersect(back_blits, back, damage_fb),
        "damage presented during a held geometry must never reach the clean cache"
    );
    rig.shutdown();
}

#[test]
fn guest_pointer_move_is_independent_of_stale_placements() {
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
    assert_eq!(
        placement(&initial, surface)
            .expect("placement")
            .visible_rect,
        Rect::new(100, 80, 400, 300)
    );

    // Hold a new guest geometry so the applied layout stays stale.
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 420, 210, 500, 360)],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(30));
    let expected = TabletMapper::map_guest(900.0, 450.0, Size { w: 1440, h: 900 });
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::PointerMoveGuest {
            surface,
            x: 900.0,
            y: 450.0,
        }));
    assert!(
        wait_until_qmp_abs(&rig, expected.0, expected.1),
        "guest-absolute moves must map without consulting the stale placement"
    );
    rig.shutdown();
}

#[test]
fn zoom_click_route_targets_the_detected_button_center() {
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
    let placed = placement(&initial, surface).expect("placement");
    let zoom = (
        f64::from(placed.visible_rect.x) + placed.traffic_lights.zoom.0,
        f64::from(placed.visible_rect.y) + placed.traffic_lights.zoom.1,
    );
    let expected = TabletMapper::map_guest(zoom.0, zoom.1, Size { w: 1440, h: 900 });
    for event in [
        HostInputEvent::Key {
            surface,
            key: HostKey::AltLeft,
            down: true,
            repeat: false,
            text: None,
        },
        HostInputEvent::PointerMoveGuest {
            surface,
            x: zoom.0,
            y: zoom.1,
        },
        HostInputEvent::PointerButton {
            surface,
            button: PointerButton::Left,
            down: true,
        },
        HostInputEvent::PointerButton {
            surface,
            button: PointerButton::Left,
            down: false,
        },
        HostInputEvent::Key {
            surface,
            key: HostKey::AltLeft,
            down: false,
            repeat: false,
            text: None,
        },
    ] {
        rig.backend.send_event(PresentEvent::Input(event));
    }
    assert!(
        wait_until_qmp_abs(&rig, expected.0, expected.1),
        "zoom click must move to the placement's zoom center"
    );
    rig.shutdown();
}

#[test]
fn active_resize_freezes_preview_and_resyncs_after_release() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    let initial_rect = Rect::new(100, 80, 400, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    assert_eq!(
        placement(&initial, surface)
            .expect("initial placement")
            .visible_rect,
        initial_rect
    );

    rig.backend.send_event(PresentEvent::ResizeActive {
        surface,
        active: true,
    });
    let live_rect = Rect::new(100, 80, 520, 340);
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 100, 80, 520, 340)],
        Some(501),
    ));
    // Well inside GEOMETRY_SETTLE_MS and without fresh damage: active resize
    // geometry must reach the host immediately, while blits stay frozen for
    // the anchored 1:1 preview until the post-resize resync.
    let live = rig
        .backend
        .wait_present(Duration::from_millis(80), |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == live_rect)
        })
        .expect("live resize geometry must not wait for the settle guard");
    let live_placement = placement(&live, surface).expect("live placement");
    assert_eq!(live_placement.visible_rect, live_rect);
    assert!(
        blits_of(&live, surface).is_none(),
        "active resize keeps the previous buffer anchored until bounds settle and a fresh frame arrives"
    );

    rig.backend.send_event(PresentEvent::ResizeActive {
        surface,
        active: false,
    });
    rig.backend
        .send_event(PresentEvent::GeometrySettled { surface });
    // Let the post-resize reconciliation present finish before testing the
    // restored settle guard.
    std::thread::sleep(Duration::from_millis(250));
    let after_release = rig.backend.last_present().expect("present after release");
    let final_rect = Rect::new(100, 80, 600, 380);
    rig.windows.send_snapshot(presentation_snapshot(
        3,
        vec![app_window(42, 100, 80, 600, 380)],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(40));
    let held = rig.backend.last_present().expect("present during settle");
    assert_eq!(
        placement(&held, surface)
            .expect("held placement")
            .visible_rect,
        live_rect,
        "after resize ends the normal settle guard applies again"
    );
    let settled = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > after_release.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == final_rect)
        })
        .expect("settled geometry after release");
    let settled_placement = placement(&settled, surface).expect("settled placement");
    let settled_dib = Rect::new(
        0,
        0,
        settled_placement.fb_rect.w,
        settled_placement.fb_rect.h,
    );
    assert!(master_ops_cover(
        blits_of(&settled, surface).expect("settled blits"),
        settled_dib
    ));
    rig.shutdown();
}

#[test]
fn active_move_applies_guest_geometry_immediately_without_exposing_the_moved_window() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    let initial_rect = Rect::new(100, 80, 400, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    assert_eq!(
        placement(&initial, surface)
            .expect("initial placement")
            .visible_rect,
        initial_rect
    );

    rig.backend.send_event(PresentEvent::MoveActive {
        surface,
        active: true,
    });
    let live_rect = Rect::new(160, 120, 400, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 160, 120, 400, 300)],
        Some(501),
    ));
    // Well inside GEOMETRY_SETTLE_MS and without fresh damage: active move
    // geometry must reach the host immediately, but the moved window itself
    // must not receive a full-window expose on every step.
    let live = rig
        .backend
        .wait_present(Duration::from_millis(80), |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == live_rect)
        })
        .expect("live move geometry must not wait for the settle guard");
    let live_placement = placement(&live, surface).expect("live placement");
    let live_dib = Rect::new(0, 0, live_placement.fb_rect.w, live_placement.fb_rect.h);
    assert!(
        blits_of(&live, surface).is_none_or(|blits| !master_ops_cover(blits, live_dib)),
        "active move must not expose the moved window"
    );

    rig.backend.send_event(PresentEvent::MoveActive {
        surface,
        active: false,
    });
    rig.backend
        .send_event(PresentEvent::GeometrySettled { surface });
    std::thread::sleep(Duration::from_millis(250));
    let after_release = rig.backend.last_present().expect("present after release");
    let final_rect = Rect::new(220, 160, 400, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        3,
        vec![app_window(42, 220, 160, 400, 300)],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(40));
    let held = rig.backend.last_present().expect("present during settle");
    assert_eq!(
        placement(&held, surface)
            .expect("held placement")
            .visible_rect,
        live_rect,
        "after move ends the normal settle guard applies again"
    );
    let settled = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > after_release.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == final_rect)
        })
        .expect("settled geometry after release");
    assert!(placement(&settled, surface).is_some());
    rig.shutdown();
}

#[test]
fn active_move_clip_size_change_exposes_rebuilt_surface_buffer() {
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
    rig.backend.send_event(PresentEvent::MoveActive {
        surface,
        active: true,
    });
    // Moving a window that is clipped by the display changes the visible crop
    // size; its recreated surface buffer must be exposed or it stays blank.
    let clipped_rect = Rect::new(240, 0, 1200, 300);
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 240, 0, 1440, 300)],
        Some(501),
    ));
    let clipped = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect == clipped_rect)
        })
        .expect("clipped move placement");
    let clipped_placement = placement(&clipped, surface).expect("clipped placement");
    let clipped_dib = Rect::new(
        0,
        0,
        clipped_placement.fb_rect.w,
        clipped_placement.fb_rect.h,
    );
    assert!(
        blits_of(&clipped, surface).is_some_and(|blits| master_ops_cover(blits, clipped_dib)),
        "a move that changes the clipped crop must expose the new surface buffer"
    );
    rig.shutdown();
}

#[test]
fn active_move_suppresses_master_blits_and_resyncs_after_release() {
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
    rig.backend.send_event(PresentEvent::MoveActive {
        surface,
        active: true,
    });
    rig.rfb.queue_update(4, 4, 8, 8, 0xEE);
    let during_move = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision && blits_of(plan, surface).is_none()
        })
        .expect("master blits for the moved surface must be suppressed while moving");
    assert!(blits_of(&during_move, surface).is_none());

    rig.backend.send_event(PresentEvent::MoveActive {
        surface,
        active: false,
    });
    let resynced = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > during_move.revision
                && placement(plan, surface).is_some_and(|p| {
                    blits_of(plan, surface).is_some_and(|blits| {
                        !p.fb_rect.is_empty()
                            && master_ops_cover(blits, Rect::new(0, 0, p.fb_rect.w, p.fb_rect.h))
                    })
                })
        })
        .expect("a full resync expose after the move settles");
    assert!(placement(&resynced, surface).is_some());
    rig.shutdown();
}

#[test]
fn active_move_freezes_overlapping_surfaces_until_full_resync() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let front = app_surface_id(42);
    let back = app_surface_id(43);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, 100, 80, 400, 300),
            app_window(43, 150, 120, 600, 450),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, front) && placements_with_surface(plan, back)
        })
        .expect("initial plan");
    rig.backend.send_event(PresentEvent::MoveActive {
        surface: front,
        active: true,
    });
    rig.rfb.queue_update(120, 100, 80, 80, 0xCC);
    let frozen = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision && plan.blits.is_empty()
        })
        .expect("moving one window must freeze every surface buffer");
    assert!(blits_of(&frozen, front).is_none());
    assert!(blits_of(&frozen, back).is_none());

    rig.backend.send_event(PresentEvent::MoveActive {
        surface: front,
        active: false,
    });
    rig.backend
        .send_event(PresentEvent::GeometrySettled { surface: front });
    let resynced = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > frozen.revision
                && placement(plan, front).is_some_and(|p| {
                    !p.fb_rect.is_empty()
                        && blits_of(plan, front).is_some_and(|blits| {
                            master_ops_cover(blits, Rect::new(0, 0, p.fb_rect.w, p.fb_rect.h))
                        })
                })
                && blits_of(plan, back).is_some_and(|blits| !blits.ops.is_empty())
        })
        .expect("full resync must expose every visible surface");
    assert!(placement(&resynced, back).is_some());
    rig.shutdown();
}

fn wait_until_qmp_abs(rig: &Rig, x: u16, y: u16) -> bool {
    let deadline = std::time::Instant::now() + T;
    loop {
        let events: Vec<serde_json::Value> = rig
            .qmp
            .commands_named("input-send-event")
            .into_iter()
            .filter_map(|command| {
                command
                    .pointer("/arguments/events")
                    .and_then(|events| events.as_array())
                    .cloned()
            })
            .flatten()
            .collect();
        let has_x = events.iter().any(|event| {
            event.get("type").and_then(|value| value.as_str()) == Some("abs")
                && event.pointer("/data/axis").and_then(|value| value.as_str()) == Some("x")
                && event
                    .pointer("/data/value")
                    .and_then(|value| value.as_u64())
                    == Some(u64::from(x))
        });
        let has_y = events.iter().any(|event| {
            event.get("type").and_then(|value| value.as_str()) == Some("abs")
                && event.pointer("/data/axis").and_then(|value| value.as_str()) == Some("y")
                && event
                    .pointer("/data/value")
                    .and_then(|value| value.as_u64())
                    == Some(u64::from(y))
        });
        if has_x && has_y {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
