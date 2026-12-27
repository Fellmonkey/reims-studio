use proptest::prelude::*;

use super::*;
use crate::types::Size;

#[test]
fn tablet_mapper_maps_absolute_guest_points_and_clamps() {
    let display = Size { w: 1440, h: 900 };
    assert_eq!(TabletMapper::map_guest(0.0, 0.0, display), (0, 0));
    assert_eq!(
        TabletMapper::map_guest(720.0, 450.0, display),
        (16_384, 16_384)
    );
    assert_eq!(
        TabletMapper::map_guest(1440.0, 900.0, display),
        (32_767, 32_767)
    );
    assert_eq!(
        TabletMapper::map_guest(161.5, 95.5, display),
        (units(161.5 / 1440.0), units(95.5 / 900.0))
    );
    assert_eq!(TabletMapper::map_guest(-50.0, 1000.0, display), (0, 32_767));
    assert_eq!(
        TabletMapper::map_guest(f64::NAN, 100.0, display),
        (0, units(100.0 / 900.0))
    );
    assert_eq!(
        TabletMapper::map_guest(10.0, 10.0, Size { w: 0, h: 0 }),
        (0, 0)
    );
}

#[test]
fn tablet_mapper_corners_center_and_scale() {
    let surface = SurfacePoints {
        origin_x: 0,
        origin_y: 0,
        w: 1920,
        h: 1080,
    };
    let display = Size { w: 1920, h: 1080 };
    assert_eq!(
        TabletMapper::map_local(surface, 0.0, 0.0, 1920, 1080, display),
        (0, 0)
    );
    assert_eq!(
        TabletMapper::map_local(surface, 1920.0, 1080.0, 1920, 1080, display),
        (32_767, 32_767)
    );
    assert_eq!(
        TabletMapper::map_local(surface, 960.0, 540.0, 1920, 1080, display),
        (16_384, 16_384)
    );

    // App window at (100, 50) sized 800x600 guest points, drawn at 2x (HiDPI).
    let window = SurfacePoints {
        origin_x: 100,
        origin_y: 50,
        w: 800,
        h: 600,
    };
    let display = Size { w: 1440, h: 900 };
    assert_eq!(
        TabletMapper::map_local(window, 0.0, 0.0, 1600, 1200, display),
        (units(100.0 / 1440.0), units(50.0 / 900.0))
    );
    assert_eq!(
        TabletMapper::map_local(window, 800.0, 600.0, 1600, 1200, display),
        (units(500.0 / 1440.0), units(350.0 / 900.0))
    );
    assert_eq!(
        TabletMapper::map_local(window, 1600.0, 1200.0, 1600, 1200, display),
        (units(900.0 / 1440.0), units(650.0 / 900.0))
    );
}

#[test]
fn tablet_mapper_letterbox_clamps_and_edges() {
    let display = Size { w: 1440, h: 900 };
    // Centered 720x900 content strip inside the display; letterbox bars are
    // resolved by the caller, which passes content-relative coordinates.
    let strip = SurfacePoints {
        origin_x: 360,
        origin_y: 0,
        w: 720,
        h: 900,
    };
    assert_eq!(
        TabletMapper::map_local(strip, 0.0, 450.0, 720, 900, display),
        (8_192, 16_384)
    );
    assert_eq!(
        TabletMapper::map_local(strip, 720.0, 450.0, 720, 900, display),
        (24_575, 16_384)
    );
    assert_eq!(
        TabletMapper::map_local(strip, -100.0, 450.0, 720, 900, display),
        (units(260.0 / 1440.0), 16_384)
    );
    assert_eq!(
        TabletMapper::map_local(strip, 820.0, 450.0, 720, 900, display),
        (units(1180.0 / 1440.0), 16_384)
    );
    // Window partly off-screen left/top clamps at 0.
    let off_origin = SurfacePoints {
        origin_x: -200,
        origin_y: -100,
        w: 400,
        h: 300,
    };
    assert_eq!(
        TabletMapper::map_local(off_origin, 0.0, 0.0, 400, 300, display),
        (0, 0)
    );
    assert_eq!(
        TabletMapper::map_local(off_origin, 200.0, 150.0, 400, 300, display),
        (0, units(50.0 / 900.0))
    );
    assert_eq!(
        TabletMapper::map_local(off_origin, 400.0, 300.0, 400, 300, display),
        (units(200.0 / 1440.0), units(200.0 / 900.0))
    );
    // Window partly off-screen right/bottom clamps at 32767.
    let off_end = SurfacePoints {
        origin_x: 1400,
        origin_y: 880,
        w: 400,
        h: 300,
    };
    assert_eq!(
        TabletMapper::map_local(off_end, 400.0, 300.0, 400, 300, display),
        (32_767, 32_767)
    );
    // Degenerate sizes and non-finite coordinates never panic.
    let window = SurfacePoints {
        origin_x: 100,
        origin_y: 50,
        w: 800,
        h: 600,
    };
    assert_eq!(
        TabletMapper::map_local(window, 1.0, 1.0, 0, 1200, display),
        (0, units(50.5 / 900.0))
    );
    assert_eq!(
        TabletMapper::map_local(window, 1.0, 1.0, 1600, 0, display),
        (units(100.5 / 1440.0), 0)
    );
    assert_eq!(
        TabletMapper::map_local(window, 1.0, 1.0, 1600, 1200, Size { w: 0, h: 0 }),
        (0, 0)
    );
    assert_eq!(
        TabletMapper::map_local(window, f64::NAN, f64::INFINITY, 1600, 1200, display),
        (0, 32_767)
    );
    assert_eq!(
        TabletMapper::map_local(window, f64::NEG_INFINITY, f64::NAN, 1600, 1200, display),
        (0, 0)
    );
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test helper mirrors the clamped 0..=32767 device-unit mapping"
)]
fn units(norm: f64) -> u16 {
    (norm.clamp(0.0, 1.0) * 32_767.0).round() as u16
}

proptest! {
    #[test]
    fn tablet_mapping_stays_in_range_and_is_monotonic(
        origin_x in -2000_i32..=2000,
        origin_y in -2000_i32..=2000,
        w in 1_u32..=3000,
        h in 1_u32..=2000,
        surface_w in 1_u32..=4000,
        surface_h in 1_u32..=3000,
        display_w in 1_u32..=4000,
        display_h in 1_u32..=3000,
        lx1 in -1000_i32..=6000,
        lx2 in -1000_i32..=6000,
        ly1 in -1000_i32..=5000,
        ly2 in -1000_i32..=5000,
    ) {
        let surface = SurfacePoints { origin_x, origin_y, w, h };
        let display = Size { w: display_w, h: display_h };
        let (ax, ay) = TabletMapper::map_local(
            surface, f64::from(lx1), f64::from(ly1), surface_w, surface_h, display,
        );
        let (bx, by) = TabletMapper::map_local(
            surface, f64::from(lx2), f64::from(ly2), surface_w, surface_h, display,
        );
        prop_assert!(ax <= 32_767 && ay <= 32_767 && bx <= 32_767 && by <= 32_767);
        if lx1 <= lx2 {
            prop_assert!(ax <= bx);
        }
        if ly1 <= ly2 {
            prop_assert!(ay <= by);
        }
    }
}
