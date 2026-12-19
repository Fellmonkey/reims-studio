//! Criterion bench for the `qemu-img -p` progress parsing.
//!
//! `qimg::progress_from_chunk` is crate-private, so this external bench
//! mirrors it: the pre-fix shape (keep the whole stream, lossy-convert and
//! rescan it on every read) stays as `full_rescan_reference`, while the
//! `growing_stream` ID tracks the shipping tail parse across the fix -- a
//! `--baseline before` saved before the change reports the speedup
//! directly. Fixed inputs only: no child process, filesystem, network or
//! clock.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

/// `-p` updates fed per iteration: a long convert emits tens of thousands.
const UPDATES: u32 = 2_000;

/// Mirrors `qimg::PROGRESS_TAIL_BYTES`.
const PROGRESS_TAIL_BYTES: usize = 1024;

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

/// Same parser as `qimg::progress_permille`.
fn progress_permille(text: &str) -> Option<u64> {
    let end = text.rfind('%')?;
    let before = &text[..end];
    let start =
        before.rfind(|character: char| !(character.is_ascii_digit() || character == '.'))? + 1;
    let number = &before[start..];
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (number, ""),
    };
    let whole: u64 = whole.parse().ok()?;
    let tenths: u64 = u64::from(fraction.chars().next()?.to_digit(10)?);
    Some((whole.saturating_mul(10) + tenths).min(1000))
}

/// Pre-fix shape: every byte ever written stays in the buffer, and each
/// read lossy-converts and rescans all of it (quadratic in the stream).
fn full_rescan(buffer: &mut Vec<u8>, chunk: &[u8]) -> Option<u64> {
    buffer.extend_from_slice(chunk);
    progress_permille(&String::from_utf8_lossy(buffer))
}

/// Shipping shape: parse the freshest update, then keep only the bounded
/// tail after the last separator for the next read.
fn tail_parse(buffer: &mut Vec<u8>, chunk: &[u8]) -> Option<u64> {
    buffer.extend_from_slice(chunk);
    let permille = progress_permille(&String::from_utf8_lossy(buffer));
    if let Some(cut) = buffer
        .iter()
        .rposition(|byte| matches!(byte, b'\r' | b'\n'))
    {
        buffer.drain(..=cut);
    }
    if let Some(excess) = buffer.len().checked_sub(PROGRESS_TAIL_BYTES) {
        buffer.drain(..excess);
    }
    permille
}

fn bench_growing_stream(criterion: &mut Criterion) {
    let updates: Vec<Vec<u8>> = (0..UPDATES).map(update).collect();
    criterion.bench_function("qimg_progress/growing_stream", |bencher| {
        bencher.iter_batched(
            Vec::new,
            |mut buffer| {
                let mut last = None;
                for chunk in &updates {
                    last = tail_parse(&mut buffer, chunk);
                }
                black_box((last, buffer.capacity()))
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
