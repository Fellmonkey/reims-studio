//! Per-window traffic-light geometry cache fed from guest framebuffer pixels.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reims_stream::damage::DamageRegion;
use reims_stream::layout::{
    Layout, TrafficLights, WindowRole, detect_traffic_lights, titlebar_scan_rect, visible_fb_region,
};
use reims_stream::types::{FrameBuffer, SurfaceId};

use super::runtime::{Engine, lock_frame};

/// Updates the guest-local traffic-light centers on every placement.
///
/// When `master` is given, application windows whose geometry is new or whose
/// titlebar strip was damaged are re-detected from the master framebuffer.
/// Detection only replaces a cached value when all three saturated buttons
/// are found; otherwise the last known centers are kept and the standard
/// layout is used when nothing was detected yet.
pub(super) fn apply_traffic_lights(
    layout: &mut Layout,
    master: Option<&FrameBuffer>,
    cache: &mut BTreeMap<SurfaceId, TrafficLights>,
    probes: &mut BTreeSet<SurfaceId>,
) {
    if let Some(master) = master {
        let mut detections = Vec::new();
        for placement in &layout.placements {
            if !matches!(placement.role, WindowRole::App) {
                continue;
            }
            let surface = placement.surface;
            if !probes.contains(&surface) && cache.contains_key(&surface) {
                continue;
            }
            let visible_region = visible_fb_region(layout, surface);
            let detected = detect_traffic_lights(
                master,
                placement.visible_rect,
                placement.fb_rect,
                &visible_region,
            );
            detections.push((surface, detected));
        }
        for (surface, detected) in detections {
            match detected {
                Some(lights) => {
                    cache.insert(surface, lights);
                }
                None => {
                    cache.entry(surface).or_insert(TrafficLights::STANDARD);
                }
            }
            probes.remove(&surface);
        }
        probes.clear();
    }
    for placement in &mut layout.placements {
        placement.traffic_lights = cache
            .get(&placement.surface)
            .copied()
            .unwrap_or(TrafficLights::STANDARD);
    }
    if let Some(mac) = &mut layout.mac_desktop {
        mac.traffic_lights = TrafficLights::STANDARD;
    }
}

impl Engine {
    /// Marks application windows whose titlebar strip intersects fresh RFB
    /// damage so their button geometry is re-detected before the next plan.
    pub(super) fn mark_traffic_damage(&mut self, damage: &DamageRegion) {
        let Some(layout) = &self.layout else {
            return;
        };
        let mut touched = Vec::new();
        for placement in &layout.placements {
            if !matches!(placement.role, WindowRole::App) {
                continue;
            }
            let Some(scan) = titlebar_scan_rect(placement.visible_rect, placement.fb_rect) else {
                continue;
            };
            if damage
                .rects()
                .iter()
                .any(|rect| !rect.intersection(scan).is_empty())
            {
                touched.push(placement.surface);
            }
        }
        self.traffic_probe.extend(touched);
    }

    /// Applies cached or freshly detected traffic-light centers to `layout`.
    ///
    /// Detection reads the master framebuffer and is therefore only run when
    /// `geometry_settled` is true: while a placement is held back the layout
    /// no longer matches the master pixels.
    pub(super) fn refresh_traffic_lights(&mut self, layout: &mut Layout, geometry_settled: bool) {
        let needs_probe = geometry_settled
            && layout.placements.iter().any(|placement| {
                matches!(placement.role, WindowRole::App)
                    && (self.traffic_probe.contains(&placement.surface)
                        || !self.traffic_lights.contains_key(&placement.surface))
            });
        if needs_probe {
            let frame = Arc::clone(&self.frame);
            let master = lock_frame(&frame);
            apply_traffic_lights(
                layout,
                Some(&master),
                &mut self.traffic_lights,
                &mut self.traffic_probe,
            );
        } else {
            apply_traffic_lights(
                layout,
                None,
                &mut self.traffic_lights,
                &mut self.traffic_probe,
            );
        }
        for placement in &layout.placements {
            if let Some(settled) = self.settled_placements.get_mut(&placement.surface) {
                settled.traffic_lights = placement.traffic_lights;
            }
        }
    }

    /// Drops cached button geometry and probe state for `surface`.
    pub(super) fn clear_traffic_state(&mut self, surface: SurfaceId) {
        self.traffic_lights.remove(&surface);
        self.traffic_probe.remove(&surface);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_stream::layout::{
        FitTransform, GeometryPolicy, PlacementGeometry, SurfacePlacement, WindowKey,
    };
    use reims_stream::types::{Rect, Size, StreamView, app_surface_id};

    fn layout_with(surface: SurfaceId, visible: Rect, fb_rect: Rect) -> Layout {
        Layout {
            view: StreamView::AppWindows,
            policy: GeometryPolicy::Native,
            display_points: Size { w: 400, h: 300 },
            fb_to_points: (1.0, 1.0),
            placements: vec![SurfacePlacement {
                surface,
                key: WindowKey {
                    window_id: 42,
                    pid: 501,
                    bundle: String::from("com.example.App"),
                    app: String::from("App"),
                },
                role: WindowRole::App,
                z: 0,
                visible_rect: visible,
                fb_rect,
                geometry: PlacementGeometry::Mirrored { rect: visible },
                focusable: true,
                show_in_taskbar: true,
                traffic_lights: TrafficLights::STANDARD,
            }],
            mac_desktop: None,
            fit: FitTransform {
                origin_x: 0.0,
                origin_y: 0.0,
                scale: 1.0,
            },
        }
    }

    fn master_with_lights(lights: TrafficLights, colors: [[u8; 4]; 3]) -> FrameBuffer {
        let mut frame = FrameBuffer::new(400, 300);
        for pixel in frame.pixels_mut().as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&[32, 32, 32, 255]);
        }
        for (center, color) in [
            (lights.close, colors[0]),
            (lights.minimize, colors[1]),
            (lights.zoom, colors[2]),
        ] {
            for py in 0..300_i32 {
                for px in 0..400_i32 {
                    let dx = f64::from(px) + 0.5 - center.0;
                    let dy = f64::from(py) + 0.5 - center.1;
                    if dx * dx + dy * dy <= 49.0 {
                        let Ok(x) = u16::try_from(px) else {
                            continue;
                        };
                        let Ok(y) = u16::try_from(py) else {
                            continue;
                        };
                        if let Some(offset) = frame.row_offset(x, y) {
                            frame.pixels_mut()[offset..offset + 4].copy_from_slice(&color);
                        }
                    }
                }
            }
        }
        frame
    }

    const RED: [u8; 4] = [86, 95, 255, 255];
    const YELLOW: [u8; 4] = [46, 189, 255, 255];
    const GREEN: [u8; 4] = [65, 205, 40, 255];
    const GRAY: [u8; 4] = [170, 170, 170, 255];

    #[test]
    fn detected_centers_land_in_the_surface_placement() {
        let surface = app_surface_id(42);
        let visible = Rect::new(20, 10, 400, 300);
        let fb_rect = Rect::new(20, 10, 400, 300);
        let lights = TrafficLights {
            close: (15.5, 15.5),
            minimize: (38.5, 15.5),
            zoom: (61.5, 15.5),
        };
        let master = master_with_lights(lights, [RED, YELLOW, GREEN]);
        let mut layout = layout_with(surface, visible, fb_rect);
        let mut cache = BTreeMap::new();
        let mut probes = BTreeSet::from([surface]);
        apply_traffic_lights(&mut layout, Some(&master), &mut cache, &mut probes);
        let placed = layout.placements[0].traffic_lights;
        assert!((placed.zoom.0 - 61.5).abs() <= 1.0);
        assert!((placed.zoom.1 - 15.5).abs() <= 1.0);
        assert!(probes.is_empty());
        assert!(cache.contains_key(&surface));
    }

    #[test]
    fn gray_restyles_keep_last_detected_centers_and_fall_back_to_standard() {
        let surface = app_surface_id(42);
        let visible = Rect::new(0, 0, 400, 300);
        let fb_rect = Rect::new(0, 0, 400, 300);
        let mut layout = layout_with(surface, visible, fb_rect);
        let mut cache = BTreeMap::new();
        let mut probes = BTreeSet::new();

        let gray = master_with_lights(TrafficLights::STANDARD, [GRAY, GRAY, GRAY]);
        probes.insert(surface);
        apply_traffic_lights(&mut layout, Some(&gray), &mut cache, &mut probes);
        assert_eq!(layout.placements[0].traffic_lights, TrafficLights::STANDARD);

        let inset = TrafficLights {
            close: (25.5, 25.5),
            minimize: (48.5, 25.5),
            zoom: (71.5, 25.5),
        };
        let colored = master_with_lights(inset, [RED, YELLOW, GREEN]);
        probes.insert(surface);
        apply_traffic_lights(&mut layout, Some(&colored), &mut cache, &mut probes);
        let detected = layout.placements[0].traffic_lights;
        assert!((detected.zoom.0 - inset.zoom.0).abs() <= 1.0);
        assert!((detected.zoom.1 - inset.zoom.1).abs() <= 1.0);

        probes.insert(surface);
        apply_traffic_lights(&mut layout, Some(&gray), &mut cache, &mut probes);
        let kept = layout.placements[0].traffic_lights;
        assert!((kept.zoom.0 - inset.zoom.0).abs() <= 1.0);
        assert!((kept.zoom.1 - inset.zoom.1).abs() <= 1.0);
    }
}
