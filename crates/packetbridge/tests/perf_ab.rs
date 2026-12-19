//! A/B timing measurements for packetbridge's per-frame hot path.
//!
//! Ignored by default: they only print elapsed time, never assert on it
//! (machine noise would make thresholds flaky). Run them by hand and
//! compare the printed numbers across a change:
//!
//! ```text
//! cargo test -p reims-packetbridge --features bench-api --test perf_ab -- --ignored --nocapture
//! ```
//!
//! The two bridge-internal measurements (write loop, inbound multicast)
//! go through the feature-gated `bench_api` rigs; the frame-processing
//! ones use the public API directly.

#![cfg(feature = "bench-api")]

use std::hint::black_box;
use std::time::Instant;

use reims_packetbridge::bench_api;
use reims_packetbridge::frame::{Sum16, frame_sum};
use reims_packetbridge::host::normalize_host_frames;

const FRAMES: usize = 10_000;

/// A TCP/IPv4 host frame with a `payload_len`-byte payload: Ethernet +
/// IPv4 + 32-byte TCP header, enough for normalization to repair and
/// checksum it.
fn tcp_ipv4_frame(payload_len: usize) -> Vec<u8> {
    let mut frame = vec![0u8; 14 + 20 + 32 + payload_len];
    frame[0..6].copy_from_slice(&[0x52, 0x54, 0x00, 0x11, 0x22, 0x33]);
    frame[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 0xf0]);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let ip = &mut frame[14..];
    ip[0] = 0x45;
    ip[8] = 64;
    ip[9] = 6;
    let total = u16::try_from(ip.len()).unwrap_or(u16::MAX);
    ip[2..4].copy_from_slice(&total.to_be_bytes());
    ip[12..16].copy_from_slice(&[192, 0, 2, 10]);
    ip[16..20].copy_from_slice(&[192, 0, 2, 20]);
    let tcp = &mut ip[20..];
    tcp[0..2].copy_from_slice(&12345u16.to_be_bytes());
    tcp[2..4].copy_from_slice(&23456u16.to_be_bytes());
    tcp[4..8].copy_from_slice(&1000u32.to_be_bytes());
    tcp[12] = 0x80;
    tcp[13] = 0x99;
    for (index, byte) in tcp[32..].iter_mut().enumerate() {
        *byte = u8::try_from(index.wrapping_mul(37) & 0xff).unwrap_or(0);
    }
    frame
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_write_loop_10k_frames() {
    let mut bench = bench_api::WriteLoopBench::start(1500, FRAMES).expect("write-loop bench setup");
    let started = Instant::now();
    while bench.send_next().expect("queue frame") {}
    bench.wait_drained().expect("drain frames");
    let elapsed = started.elapsed();
    bench.stop().expect("stop write loop");
    println!("write_loop {FRAMES} frames x1500B: {elapsed:?}");
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_dispatch_inbound_multicast_4() {
    let bench = bench_api::DispatchBench::start(512, FRAMES + 1, 4);
    let started = Instant::now();
    for _ in 0..FRAMES {
        bench.dispatch();
    }
    let elapsed = started.elapsed();
    let received = bench.received();
    assert_eq!(
        received,
        vec![FRAMES; 4],
        "every guest must receive every frame"
    );
    println!("dispatch_inbound multicast 4 x{FRAMES}: {elapsed:?}");
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_normalize_host_frames_tcp() {
    let frame = tcp_ipv4_frame(1400);
    let started = Instant::now();
    for _ in 0..FRAMES {
        let packets = normalize_host_frames(black_box(&frame), 1500);
        black_box(packets);
    }
    let elapsed = started.elapsed();
    println!("normalize_host_frames TCP x{FRAMES}: {elapsed:?}");
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_checksum_pseudo_copy_vs_slice_fold() {
    let header = [0u8; 12];
    let payload = vec![0x5au8; 1440];

    let started = Instant::now();
    for _ in 0..FRAMES {
        let mut pseudo = Vec::with_capacity(header.len() + payload.len());
        pseudo.extend_from_slice(&header);
        pseudo.extend_from_slice(&payload);
        black_box(frame_sum(&pseudo));
    }
    let copied = started.elapsed();

    let started = Instant::now();
    for _ in 0..FRAMES {
        let mut sum = Sum16::new();
        sum.update(&header);
        sum.update(&payload);
        black_box(sum.finish());
    }
    let folded = started.elapsed();
    println!("checksum x{FRAMES}: pseudo-copy {copied:?} vs slice-fold {folded:?}");
}
