//! Synthetic menu bar presentation, lifecycle and input-forwarding tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reims_platform::present::PresentEvent;
use reims_stream::blit::BlitSource;
use reims_stream::input::{HostInputEvent, PointerButton, SurfacePoints, TabletMapper};
use reims_stream::layout::WindowRole;
use reims_stream::types::{
    MAC_DESKTOP_SURFACE_ID, MENUBAR_SURFACE_ID, MenuBarSlot, Rect, Size, StreamView, WindowInfo,
    WindowSnapshot, app_surface_id,
};

use super::harness::{
    FakeRfbAuth, RecordedCommand, Rig, Setup, app_window, placement, placements_with_surface,
    snapshot_with, wait_until,
};

const T: Duration = Duration::from_secs(5);

fn menubar_slot() -> MenuBarSlot {
    MenuBarSlot {
        h: 30,
        x0: 0,
        x1: 1440,
    }
}

fn menubar_snapshot(
    seq: u64,
    windows: Vec<WindowInfo>,
    front_pid: Option<i32>,
    menubar: Option<MenuBarSlot>,
) -> WindowSnapshot {
    let mut snapshot = snapshot_with(seq, windows);
    snapshot.front_pid = front_pid;
    snapshot.menubar = menubar;
    snapshot
}

fn qmp_events(rig: &Rig) -> Vec<serde_json::Value> {
    rig.qmp
        .commands_named("input-send-event")
        .into_iter()
        .filter_map(|command| {
            command
                .pointer("/arguments/events")
                .and_then(|events| events.as_array())
                .cloned()
        })
        .flatten()
        .collect()
}

fn wait_button(rig: &Rig, down: bool) -> bool {
    wait_until(T, || {
        qmp_events(rig).iter().any(|event| {
            event.get("type").and_then(|value| value.as_str()) == Some("btn")
                && event
                    .pointer("/data/button")
                    .and_then(|value| value.as_str())
                    == Some("left")
                && event
                    .pointer("/data/down")
                    .and_then(|value| value.as_bool())
                    == Some(down)
        })
    })
}

fn has_abs(events: &[serde_json::Value], x: u16, y: u16) -> bool {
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
    has_x && has_y
}

#[test]
fn menubar_plan_is_cropped_from_master_and_mac_mode_has_only_desktop() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let app = app_surface_id(42);
    rig.windows.send_snapshot(menubar_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
        Some(menubar_slot()),
    ));
    let plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::AppWindows
                && placements_with_surface(plan, MENUBAR_SURFACE_ID)
                && placements_with_surface(plan, app)
        })
        .expect("app windows plan with menu bar");
    assert_eq!(plan.placements.len(), 2);
    assert_eq!(plan.placements[0].surface, MENUBAR_SURFACE_ID);
    let menu = placement(&plan, MENUBAR_SURFACE_ID).expect("menu bar placement");
    assert_eq!(menu.surface, MENUBAR_SURFACE_ID);
    assert_eq!(menu.key.window_id, 0);
    assert_eq!(menu.key.pid, 501);
    assert_eq!(menu.key.bundle, "com.example.App");
    assert_eq!(menu.key.app, "Demo");
    assert_eq!(
        menu.role,
        WindowRole::MenuBar {
            front_pid: 501,
            bundle: "com.example.App".to_owned(),
            app: "Demo".to_owned(),
        }
    );
    assert_eq!(menu.z, 0);
    assert_eq!(menu.visible_rect, Rect::new(0, 0, 1440, 30));
    // 1440x900 points on the 64x48 fake master framebuffer.
    assert_eq!(menu.fb_rect, Rect::new(0, 0, 64, 2));
    assert!(!menu.focusable);
    assert!(!menu.show_in_taskbar);

    let app_place = placement(&plan, app).expect("app placement");
    assert_eq!(app_place.z, 1);
    assert_eq!(app_place.visible_rect, Rect::new(100, 80, 400, 300));

    let menu_blits = plan
        .blits
        .iter()
        .find(|blits| blits.surface == MENUBAR_SURFACE_ID)
        .expect("menu bar blits");
    assert!(menu_blits.clears);
    let op = menu_blits
        .ops
        .iter()
        .find(|op| op.source == BlitSource::Master)
        .expect("menu bar cropped from the master frame");
    assert_eq!(op.src, Rect::new(0, 0, 64, 2));
    assert_eq!(
        (op.dst_x, op.dst_y, op.rows, op.row_bytes),
        (0, 0, 2, 64 * 4)
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::ShowSurface(surface) if *surface == MENUBAR_SURFACE_ID
            ))
            .is_some(),
        "menu bar surface shown"
    );

    let app_revision = plan.revision;
    assert!(rig.engine.set_view(StreamView::MacMode));
    let mac = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::MacMode
                && plan.revision > app_revision
                && placements_with_surface(plan, MAC_DESKTOP_SURFACE_ID)
        })
        .expect("mac mode plan");
    assert_eq!(mac.placements.len(), 1);
    assert_eq!(mac.placements[0].surface, MAC_DESKTOP_SURFACE_ID);
    assert!(!placements_with_surface(&mac, MENUBAR_SURFACE_ID));
    assert_eq!(mac.placements[0].visible_rect, Rect::new(0, 0, 1440, 900));
    assert_eq!(mac.placements[0].fb_rect, Rect::new(0, 0, 64, 48));
    assert!(
        mac.blits
            .iter()
            .all(|blits| blits.surface != MENUBAR_SURFACE_ID)
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::HideSurface(surface) if *surface == MENUBAR_SURFACE_ID
            ))
            .is_some(),
        "menu bar surface hidden in Mac mode"
    );
    rig.shutdown();
}

#[test]
fn menubar_follows_snapshot_slot_presence_without_affecting_slotless_windows() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let app = app_surface_id(42);
    rig.windows.send_snapshot(menubar_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
        None,
    ));
    let no_bar = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::AppWindows && placements_with_surface(plan, app)
        })
        .expect("slotless app plan");
    assert_eq!(no_bar.placements.len(), 1);
    assert!(!placements_with_surface(&no_bar, MENUBAR_SURFACE_ID));
    assert_eq!(placement(&no_bar, app).expect("app").z, 0);
    let no_bar_revision = no_bar.revision;

    rig.windows.send_snapshot(menubar_snapshot(
        2,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
        Some(menubar_slot()),
    ));
    let with_bar = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > no_bar_revision
                && placements_with_surface(plan, MENUBAR_SURFACE_ID)
                && placements_with_surface(plan, app)
        })
        .expect("plan with menu bar");
    assert_eq!(with_bar.placements.len(), 2);
    assert_eq!(with_bar.placements[0].surface, MENUBAR_SURFACE_ID);
    assert_eq!(placement(&with_bar, MENUBAR_SURFACE_ID).expect("menu").z, 0);
    assert_eq!(placement(&with_bar, app).expect("app").z, 1);
    let with_bar_revision = with_bar.revision;

    rig.windows.send_snapshot(menubar_snapshot(
        3,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
        None,
    ));
    let without_bar = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > with_bar_revision
                && placements_with_surface(plan, app)
                && !placements_with_surface(plan, MENUBAR_SURFACE_ID)
        })
        .expect("plan after menu bar slot disappeared");
    assert_eq!(without_bar.placements.len(), 1);
    assert!(!placements_with_surface(&without_bar, MENUBAR_SURFACE_ID));
    assert_eq!(placement(&without_bar, app).expect("app").z, 0);
    rig.shutdown();
}

#[test]
fn menubar_pointer_events_forward_guest_coordinates_without_focus_raise() {
    let raised = Arc::new(Mutex::new(Vec::<(i32, u32)>::new()));
    let captured = Arc::clone(&raised);
    let mut rig = Rig::start_with(
        Setup {
            raise_handler: Some(Arc::new(move |pid, window_id| {
                captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((pid, window_id));
            })),
            ..Setup::default()
        },
        FakeRfbAuth::VncNoCheck,
    );
    rig.windows.send_snapshot(menubar_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
        Some(menubar_slot()),
    ));
    rig.backend
        .wait_present(T, |plan| placements_with_surface(plan, MENUBAR_SURFACE_ID))
        .expect("menu bar plan");

    let points = SurfacePoints {
        origin_x: 0,
        origin_y: 0,
        w: 1440,
        h: 30,
    };
    let display = Size { w: 1440, h: 900 };
    let (x1, y1) = TabletMapper::map_local(points, 144.0, 15.0, 1440, 30, display);
    let (x2, y2) = TabletMapper::map_local(points, 720.0, 12.0, 1440, 30, display);
    assert_ne!((x1, y1), (0, 0));

    let send = |event: HostInputEvent| {
        assert!(rig.backend.send_event(PresentEvent::Input(event)));
    };
    send(HostInputEvent::PointerMove {
        surface: MENUBAR_SURFACE_ID,
        x: 144.0,
        y: 15.0,
        surface_w: 1440,
        surface_h: 30,
    });
    assert!(
        wait_until(T, || has_abs(&qmp_events(&rig), x1, y1)),
        "menu bar pointer move must reach guest coordinates {x1},{y1}"
    );
    send(HostInputEvent::PointerButton {
        surface: MENUBAR_SURFACE_ID,
        button: PointerButton::Left,
        down: true,
    });
    assert!(
        wait_button(&rig, true),
        "menu bar press must forward to the guest"
    );
    send(HostInputEvent::PointerMove {
        surface: MENUBAR_SURFACE_ID,
        x: 720.0,
        y: 12.0,
        surface_w: 1440,
        surface_h: 30,
    });
    assert!(
        wait_until(T, || has_abs(&qmp_events(&rig), x2, y2)),
        "menu bar drag must forward guest coordinates {x2},{y2}"
    );
    send(HostInputEvent::PointerButton {
        surface: MENUBAR_SURFACE_ID,
        button: PointerButton::Left,
        down: false,
    });
    assert!(
        wait_button(&rig, false),
        "menu bar release must forward to the guest"
    );

    // Even if a focus event reaches the engine for the non-activating menu
    // bar, focus activation must never raise an application window.
    send(HostInputEvent::Focus {
        surface: MENUBAR_SURFACE_ID,
    });
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        raised
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "menu bar input must not raise or focus a guest application window"
    );
    rig.shutdown();
}
