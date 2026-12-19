//! Criterion bench for the `qemu-img -p` progress parsing, run against the
//! real parser through the `bench-api` surface
//! (`cargo bench --features bench-api --bench qimg_progress`): the
//! `growing_stream` group feeds chunks through `qimg::progress_from_chunk`
//! itself, while `full_rescan_reference` keeps the pre-fix shape (the whole
//! stream retained, lossy-converted and rescanned on every read) on the
//! real percentage parser -- a `--baseline before` saved before a change
//! reports the speedup directly. Fixed inputs only: no child process,
//! filesystem, network or clock.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use reims_studio::bench_api::{QimgProgressBench, qimg_progress_permille};

/// `-p` updates fed per iteration: a long convert emits tens of thousands.
const UPDATES: u32 = 2_000;

/// One qemu-img update: `(done/total) xx.xx%\r` over a growing transfer.
fn update(index: u32) -> Vec<u8> {
    let hundredths = u64::from(index) * 10_000 / u64::from(UPDATES);
    format!(
        "({index}/{UPDATES}) {}.{:02}%\r",
        hundredths / 100,
        hundredths % 100
    )
    .into_bytes()
}

/// Pre-fix shape: every byte ever written stays in the buffer, and each
/// read lossy-converts and rescans all of it (quadratic in the stream).
fn full_rescan(buffer: &mut Vec<u8>, chunk: &[u8]) -> Option<u64> {
    buffer.extend_from_slice(chunk);
    qimg_progress_permille(&String::from_utf8_lossy(buffer))
}

fn bench_growing_stream(criterion: &mut Criterion) {
    let updates: Vec<Vec<u8>> = (0..UPDATES).map(update).collect();
    criterion.bench_function("qimg_progress/growing_stream", |bencher| {
        bencher.iter_batched(
            QimgProgressBench::new,
            |mut progress| {
                let mut last = None;
                for chunk in &updates {
                    last = progress.feed(chunk);
                }
                black_box((last, progress.retained()))
            },
            BatchSize::SmallInput,
        );
    });
    criterion.bench_function("qimg_progress/full_rescan_reference", |bencher| {
        bencher.iter_batched(
            Vec::new,
            |mut buffer| {
                let mut last = None;
                for chunk in &updates {
                    last = full_rescan(&mut buffer, chunk);
                }
                black_box((last, buffer.capacity()))
            },
            BatchSize::SmallInput,
        );
    });
}

criterion_group!(benches, bench_growing_stream);
criterion_main!(benches);
