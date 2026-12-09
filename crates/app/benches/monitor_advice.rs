//! Criterion bench for the pure host-monitor advice model.
//!
//! Targets are the public `reims-platform` surface (`recommend_resolution`,
//! `pick_target_monitor`): the neighbouring pure helpers that would be
//! hotter (preview downscale, diagnostics redaction, clipboard codecs)
//! are crate-private, so an external bench crate cannot reach them
//! without a visibility change made only for benchmarking. Fixed inputs
//! only -- no filesystem, network or clock access.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use reims_platform::{MonitorInfo, pick_target_monitor, recommend_resolution};

fn monitor(
    name: &str,
    width: u32,
    height: u32,
    scale_percent: u32,
    primary: bool,
    x: i32,
    y: i32,
) -> MonitorInfo {
    MonitorInfo {
        name: name.to_owned(),
        width,
        height,
        scale_percent,
        primary,
        x,
        y,
        work_width: width,
        work_height: height,
    }
}

fn fixed_monitors() -> [MonitorInfo; 4] {
    [
        monitor(r"\\.\DISPLAY1", 3840, 2160, 150, true, 0, 0),
        monitor(r"\\.\DISPLAY2", 1920, 1080, 100, false, -1920, 0),
        monitor(r"\\.\DISPLAY3", 2560, 1440, 125, false, 3840, -200),
        monitor(r"\\.\DISPLAY4", 5120, 2880, 200, false, 0, 2160),
    ]
}

fn bench_recommend_resolution(criterion: &mut Criterion) {
    let monitors = fixed_monitors();
    criterion.bench_function("recommend_resolution/fixed_monitors", |bencher| {
        bencher.iter(|| {
            let total: u32 = monitors
                .iter()
                .map(|monitor_info| {
                    let advice = recommend_resolution(black_box(monitor_info));
                    advice.width + advice.height
                })
                .sum();
            black_box(total)
        });
    });
}

fn bench_pick_target_monitor(criterion: &mut Criterion) {
    let monitors = fixed_monitors();
    criterion.bench_function("pick_target_monitor/fixed_monitors", |bencher| {
        bencher.iter(|| {
            let mut total: u32 = 0;
            for target in [
                None,
                Some("primary"),
                Some(r"\\.\DISPLAY3"),
                Some("missing"),
            ] {
                if let Some(picked) = pick_target_monitor(black_box(&monitors), target) {
                    total += picked.width + picked.height;
                }
            }
            black_box(total)
        });
    });
}

criterion_group!(
    benches,
    bench_recommend_resolution,
    bench_pick_target_monitor
);
criterion_main!(benches);
