//! Criterion bench for the core log ring buffer and byte/date formatting.
//!
//! `LogBuffer::push` runs for every launcher log line and `page` renders
//! the diagnostics panel text, so both sit on the GUI log hot path; the
//! `units` helpers format every byte/date label. All inputs are fixed
//! constants -- no filesystem, network or clock access. The app's own
//! pure helpers (`redact_text`, preview downscale) are crate-private and
//! unreachable from an external bench crate without a bench-only
//! visibility change, so this bench measures the public `reims-core`
//! surface instead.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use reims_core::log::LogBuffer;
use reims_core::units::{civil_from_days, size};

fn fixed_lines() -> Vec<String> {
    (0..64u32)
        .map(|index| format!("line {index}: stamp wait / reims-vgpu: frame={index}"))
        .collect()
}

fn bench_log_buffer_push_and_page(criterion: &mut Criterion) {
    let lines = fixed_lines();
    criterion.bench_function("log_buffer_push_page/fixed_lines", |bencher| {
        bencher.iter_batched(
            || LogBuffer::new(256),
            |mut buffer| {
                for line in &lines {
                    buffer.push(line.as_str());
                }
                // A repeated line exercises the duplicate-collapse path.
                buffer.push(lines[0].as_str());
                buffer.push(lines[0].as_str());
                black_box(buffer.page(0, 256))
            },
            BatchSize::SmallInput,
        );
    });
}

fn bench_units_formatting(criterion: &mut Criterion) {
    let byte_counts: [u64; 6] = [
        0,
        512,
        1023,
        3 * 1024 * 1024,
        5 * 1024 * 1024 * 1024 / 2,
        u64::MAX,
    ];
    let day_offsets: [i64; 4] = [0, 19_782, 20_589, -719_468];
    criterion.bench_function("units_size_and_civil_from_days/fixed_inputs", |bencher| {
        bencher.iter(|| {
            let mut total: usize = 0;
            for count in byte_counts {
                total += size(black_box(count)).len();
            }
            for days in day_offsets {
                let (year, month, day) = civil_from_days(black_box(days));
                total += usize::try_from(year.unsigned_abs()).unwrap_or(0)
                    + usize::try_from(month).unwrap_or(0)
                    + usize::try_from(day).unwrap_or(0);
            }
            black_box(total)
        });
    });
}

criterion_group!(
    benches,
    bench_log_buffer_push_and_page,
    bench_units_formatting
);
criterion_main!(benches);
