//! Criterion bench for the dashboard log-pane hot path.
//!
//! Runs against the real crate-private code through the `bench-api`
//! feature surface (`cargo bench --features bench-api --bench log_view`):
//! the per-frame pane build, the per-tick filter refresh and the raw
//! `visible_lines` everyone else caches around.
//!
//! Two fixtures: the App tab at its 256-entry ring cap with a repeated
//! line (the `(xN)` collapse path), and a 600-line file tail (the render
//! window without search paging). Fixed seeds only -- the boot touches a
//! scratch directory, the measured loops touch nothing.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use reims_studio::bench_api::LogBench;

fn scratch_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("reims-bench-{name}-{}", std::process::id()))
}

fn bench_app_tab(criterion: &mut Criterion) {
    let mut fixture = LogBench::new(&scratch_root("log-app"));
    // Past the 256-entry ring cap, so the retained buffer is full.
    fixture.seed_app_log(300);

    criterion.bench_function("log_pane/app_visible_lines_256", |bencher| {
        bencher.iter(|| black_box(fixture.visible_lines()));
    });
    criterion.bench_function("log_pane/app_pane_body_256", |bencher| {
        bencher.iter(|| black_box(fixture.pane_body()));
    });
    criterion.bench_function("log_pane/app_pane_text_uncached_256", |bencher| {
        bencher.iter(|| black_box(fixture.pane_text_uncached()));
    });
    criterion.bench_function("log_pane/app_recompute_unchanged_256", |bencher| {
        bencher.iter(|| fixture.recompute());
    });
}

fn bench_file_tab(criterion: &mut Criterion) {
    let mut fixture = LogBench::new(&scratch_root("log-file"));
    fixture.seed_file_tail(600);

    criterion.bench_function("log_pane/file_visible_lines_600", |bencher| {
        bencher.iter(|| black_box(fixture.visible_lines()));
    });
    criterion.bench_function("log_pane/file_pane_body_600", |bencher| {
        bencher.iter(|| black_box(fixture.pane_body()));
    });
    criterion.bench_function("log_pane/file_recompute_unchanged_600", |bencher| {
        bencher.iter(|| fixture.recompute());
    });
}

criterion_group!(benches, bench_app_tab, bench_file_tab);
criterion_main!(benches);
