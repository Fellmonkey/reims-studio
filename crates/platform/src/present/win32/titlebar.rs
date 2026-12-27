//! App-window titlebar hit testing against the detected traffic-light layout.
//!
//! Button centers are guest window-local points supplied through the surface
//! placement. The whole upper-left cluster band is classified explicitly so
//! an unclassified cluster click is swallowed by the host instead of reaching
//! the guest as a raw client click, while the close button stays a forwarded
//! click so the guest application handles it.

use reims_stream::layout::TrafficLights;

/// Radius, in guest points, of the traffic-light hit circles.
pub(super) const TRAFFIC_LIGHT_RADIUS_PT: f64 = 9.0;
/// Title-bar band height in guest points.
pub(super) const TITLE_BAND_PT: f64 = 28.0;
/// Extra horizontal margin, in guest points, of the safe button cluster band.
const CLUSTER_RIGHT_MARGIN_PT: f64 = 6.0;
/// Extra vertical margin, in guest points, of the safe button cluster band.
const CLUSTER_BOTTOM_MARGIN_PT: f64 = 2.0;

/// Hit-test classification of a point in guest window-local points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TitlebarHit {
    /// Raw client input forwarded to the guest.
    Client,
    /// Unclassified button-cluster point: swallowed by the host without
    /// forwarding a raw click to the guest.
    Cluster,
    /// Caption band: native drag or forwarded titlebar click.
    Caption,
    /// Minimize button.
    Minimize,
    /// Zoom button.
    Zoom,
}

fn distance_squared(x: f64, y: f64, center: (f64, f64)) -> f64 {
    let dx = x - center.0;
    let dy = y - center.1;
    dx * dx + dy * dy
}

/// Classifies a point in guest window-local points for an App window.
///
/// The detected button centers come from guest pixels and fall back to a
/// standard layout when unavailable. The close circle is raw client input
/// forwarded to the guest, minimize and zoom map to host button actions, and
/// every other point inside the button cluster band is [`TitlebarHit::Cluster`]
/// so it can never raw-trigger a guest button from an outdated layout. The
/// title band to the right of the cluster is the caption; everything else is
/// client input.
pub(super) fn app_titlebar_hit(x: f64, y: f64, lights: TrafficLights) -> TitlebarHit {
    let radius_sq = TRAFFIC_LIGHT_RADIUS_PT * TRAFFIC_LIGHT_RADIUS_PT;
    if distance_squared(x, y, lights.close) <= radius_sq {
        return TitlebarHit::Client;
    }
    if distance_squared(x, y, lights.minimize) <= radius_sq {
        return TitlebarHit::Minimize;
    }
    if distance_squared(x, y, lights.zoom) <= radius_sq {
        return TitlebarHit::Zoom;
    }
    let cluster_right = lights.close.0.max(lights.minimize.0).max(lights.zoom.0)
        + TRAFFIC_LIGHT_RADIUS_PT
        + CLUSTER_RIGHT_MARGIN_PT;
    let cluster_bottom = lights.close.1.max(lights.minimize.1).max(lights.zoom.1)
        + TRAFFIC_LIGHT_RADIUS_PT
        + CLUSTER_BOTTOM_MARGIN_PT;
    if x >= 0.0 && y >= 0.0 && x < cluster_right && y < cluster_bottom {
        return TitlebarHit::Cluster;
    }
    if (0.0..TITLE_BAND_PT).contains(&y) {
        return TitlebarHit::Caption;
    }
    TitlebarHit::Client
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present::win32::resize::edge_resize_hit;

    fn inset_lights(dx: f64, dy: f64) -> TrafficLights {
        let standard = TrafficLights::STANDARD;
        TrafficLights {
            close: (standard.close.0 + dx, standard.close.1 + dy),
            minimize: (standard.minimize.0 + dx, standard.minimize.1 + dy),
            zoom: (standard.zoom.0 + dx, standard.zoom.1 + dy),
        }
    }

    #[test]
    fn titlebar_hit_matches_standard_traffic_lights_and_title_band() {
        let lights = TrafficLights::STANDARD;
        assert_eq!(
            app_titlebar_hit(lights.close.0, lights.close.1, lights),
            TitlebarHit::Client
        );
        assert_eq!(
            app_titlebar_hit(lights.minimize.0, lights.minimize.1, lights),
            TitlebarHit::Minimize
        );
        assert_eq!(
            app_titlebar_hit(lights.zoom.0, lights.zoom.1, lights),
            TitlebarHit::Zoom
        );
        // The old fixed offsets still land on the same buttons or the safe band.
        assert_eq!(app_titlebar_hit(16.0, 14.0, lights), TitlebarHit::Client);
        assert_eq!(app_titlebar_hit(35.0, 14.0, lights), TitlebarHit::Minimize);
        assert_eq!(app_titlebar_hit(55.0, 14.0, lights), TitlebarHit::Zoom);
        // Between buttons and at the right edge of the cluster: swallowed.
        assert_eq!(app_titlebar_hit(27.0, 15.5, lights), TitlebarHit::Cluster);
        assert_eq!(app_titlebar_hit(75.0, 10.0, lights), TitlebarHit::Cluster);
        assert_eq!(app_titlebar_hit(76.0, 10.0, lights), TitlebarHit::Cluster);
        assert_eq!(app_titlebar_hit(90.0, 10.0, lights), TitlebarHit::Caption);
        assert_eq!(app_titlebar_hit(200.0, 27.9, lights), TitlebarHit::Caption);
        assert_eq!(app_titlebar_hit(200.0, 28.0, lights), TitlebarHit::Client);
        assert_eq!(app_titlebar_hit(200.0, 200.0, lights), TitlebarHit::Client);
        assert_eq!(app_titlebar_hit(15.5, 40.0, lights), TitlebarHit::Client);
    }

    #[test]
    fn inset_titlebar_hit_uses_detected_centers_and_never_forwards_the_zoom_area() {
        let lights = inset_lights(10.0, 10.0);
        assert_eq!(
            app_titlebar_hit(lights.close.0, lights.close.1, lights),
            TitlebarHit::Client
        );
        assert_eq!(
            app_titlebar_hit(lights.minimize.0, lights.minimize.1, lights),
            TitlebarHit::Minimize
        );
        assert_eq!(
            app_titlebar_hit(lights.zoom.0, lights.zoom.1, lights),
            TitlebarHit::Zoom
        );
        // A raw click at the standard zoom offset would land on the inset
        // window's green area; it must not be forwarded as client input.
        assert_eq!(app_titlebar_hit(61.5, 15.5, lights), TitlebarHit::Cluster);
        assert_eq!(
            app_titlebar_hit(lights.zoom.0, lights.zoom.1 - 12.0, lights),
            TitlebarHit::Cluster
        );
        assert_eq!(
            app_titlebar_hit(lights.zoom.0 + 11.0, lights.zoom.1, lights),
            TitlebarHit::Cluster
        );
        assert_eq!(app_titlebar_hit(90.0, 10.0, lights), TitlebarHit::Caption);
        assert_eq!(app_titlebar_hit(95.0, 10.0, lights), TitlebarHit::Caption);
        assert_eq!(app_titlebar_hit(80.0, 40.0, lights), TitlebarHit::Client);
    }

    #[test]
    fn resize_hit_test_excludes_standard_and_inset_button_centers() {
        let standard = TrafficLights::STANDARD;
        let inset = inset_lights(10.0, 10.0);
        for lights in [standard, inset] {
            for (x, y) in [lights.close, lights.minimize, lights.zoom] {
                assert_eq!(edge_resize_hit(x, y, 800, 600, 1.0), None);
                // Slightly above a button center stays inside the circle and
                // must not become a top-edge resize grab either.
                assert_eq!(edge_resize_hit(x, y - 7.0, 800, 600, 1.0), None);
            }
        }
        assert!(edge_resize_hit(0.5, 0.5, 800, 600, 1.0).is_some());
        assert!(edge_resize_hit(799.5, 0.5, 800, 600, 1.0).is_some());
    }
}
