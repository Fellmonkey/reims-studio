//! Live X11 smoke test. Ignored by default because it needs a reachable X11
//! display (for example `Xvfb :99 -screen 0 1280x800x24` with `DISPLAY=:99`).

use std::sync::{Arc, Mutex};

use reims_stream::blit::{BlitOp, BlitSource, FrameSet, SurfaceBlits};
use reims_stream::layout::{HostGeometry, PlacementGeometry, TrafficLights, WindowKey, WindowRole};
use reims_stream::rfb::CursorImage;
use reims_stream::types::{FrameBuffer, Rect, StreamView};

use crate::present::{
    CursorCommand, DragSink, PresentBackend, PresentCommand, PresentEvent, PresentPlan,
    SurfacePlacement, X11Backend,
};

#[test]
#[ignore = "needs a reachable X11 display (Xvfb or Xorg)"]
fn x11_backend_starts_presents_a_tiny_frame_and_shuts_down() {
    let sink: DragSink = Arc::new(|_| false);
    let mut backend = X11Backend::new();
    let host = HostGeometry {
        work_area: Rect::new(0, 0, 1280, 800),
        host_scale: 1.0,
        compositor_managed: false,
    };
    let channels = backend.start(host, sink).expect("start");
    channels
        .commands
        .send(PresentCommand::SetDisplay(reims_stream::types::Size {
            w: 1280,
            h: 800,
        }))
        .expect("display");
    let placement = SurfacePlacement {
        surface: 100,
        key: WindowKey {
            window_id: 1,
            pid: 1,
            bundle: String::from("test.app"),
            app: String::from("Test"),
        },
        role: WindowRole::App,
        z: 0,
        visible_rect: Rect::new(0, 0, 2, 2),
        fb_rect: Rect::new(0, 0, 2, 2),
        geometry: PlacementGeometry::Mirrored {
            rect: Rect::new(20, 20, 2, 2),
        },
        focusable: true,
        show_in_taskbar: true,
        traffic_lights: TrafficLights::STANDARD,
    };
    let master = Arc::new(Mutex::new(FrameBuffer::new(2, 2)));
    let frames = FrameSet::new(master, Vec::new());
    let op = BlitOp {
        source: BlitSource::Master,
        src_offset: 0,
        src_stride: 8,
        src: Rect::new(0, 0, 2, 2),
        dst_x: 0,
        dst_y: 0,
        dst_stride: 8,
        rows: 2,
        row_bytes: 8,
        corners: None,
    };
    let plan = PresentPlan {
        revision: 1,
        frame_seq: 1,
        geometry_seq: Some(1),
        view: StreamView::AppWindows,
        placements: vec![placement],
        blits: vec![SurfaceBlits {
            surface: 100,
            ops: vec![op],
            clears: true,
        }],
        cursor: crate::present::CursorCommand::Reset,
        focus_hint: None,
    };
    channels
        .commands
        .send(PresentCommand::Present { plan, frames })
        .expect("present");
    channels
        .commands
        .send(PresentCommand::SetDropTarget {
            surface: 100,
            enabled: true,
        })
        .expect("drop target");
    channels
        .commands
        .send(PresentCommand::SetTitle {
            surface: 100,
            title: String::from("Reims X11 Surface"),
        })
        .expect("title");
    channels
        .commands
        .send(PresentCommand::RaiseSurface {
            surface: 100,
            above: None,
        })
        .expect("raise");
    channels
        .commands
        .send(PresentCommand::FocusSurface(100))
        .expect("focus");
    let cursor = CursorImage {
        width: 2,
        height: 2,
        hotspot_x: 0,
        hotspot_y: 0,
        pixels: vec![255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 255],
    };
    channels
        .commands
        .send(PresentCommand::SetCursor(CursorCommand::Set(cursor)))
        .expect("cursor");
    channels
        .commands
        .send(PresentCommand::HideSurface(100))
        .expect("hide");
    channels
        .commands
        .send(PresentCommand::ShowSurface(100))
        .expect("show");
    channels
        .commands
        .send(PresentCommand::SetIcon {
            surface: 100,
            icon: None,
        })
        .expect("icon");
    channels
        .commands
        .send(PresentCommand::Reconfigure(HostGeometry {
            work_area: Rect::new(0, 0, 1280, 800),
            host_scale: 1.0,
            compositor_managed: false,
        }))
        .expect("reconfigure");
    channels
        .commands
        .send(PresentCommand::CloseSurface(100))
        .expect("close");
    channels
        .commands
        .send(PresentCommand::Shutdown)
        .expect("shutdown");
    channels.thread.join().expect("join");
    let events: Vec<PresentEvent> = channels.events.try_iter().collect();
    let faults: Vec<&PresentEvent> = events
        .iter()
        .filter(|event| matches!(event, PresentEvent::Fault(_)))
        .collect();
    assert!(faults.is_empty(), "unexpected backend faults: {faults:?}");
}
