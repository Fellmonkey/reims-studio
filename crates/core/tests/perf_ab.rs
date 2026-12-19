//! A/B timing measurements for the hot paths this crate owns.
//!
//! These are plain `#[test]` measurements that only print elapsed time, so
//! the regular suite stays quiet and fast; run them by hand and compare the
//! printed numbers across a change:
//!
//! ```text
//! cargo test -p reims-core --test perf_ab -- --ignored --nocapture
//! ```
//!
//! No assertions on time: machine noise would make them flaky.

use std::hint::black_box;
use std::time::Instant;

use reims_core::contracts::SIGNATURES_SCHEMA_VERSION;
use reims_core::contracts::signatures::{CrashSignature, Scope, Severity, SignatureCatalog};
use reims_core::log::LogBuffer;

/// Six signatures shaped like the launcher's embedded dictionary: plain
/// alternations, a scoped entry with exclusions, and multi-anchor patterns.
fn six_signature_catalog() -> SignatureCatalog {
    let entry = |id: &str, pattern: &str| CrashSignature {
        id: id.to_owned(),
        pattern: pattern.to_owned(),
        advice: String::from("Check the engine log for details."),
        severity: Severity::Warning,
        excludes: Vec::new(),
        scope: Scope::Body,
    };
    let mut floor = entry(
        "GPU_VULKAN_FLOOR",
        "no physical device|incompatible driver|below the floor",
    );
    floor.scope = Scope::Line;
    floor.excludes = vec![String::from("precision")];
    SignatureCatalog {
        schema_version: SIGNATURES_SCHEMA_VERSION,
        signatures: vec![
            entry(
                "GPU_DEVICE_LOST",
                "device lost|vkerror_device_lost|vk_queue_submit2",
            ),
            floor,
            entry(
                "WHPX_UNAVAILABLE",
                "whpx[\\s\\S]*(not available|failed|0x80070057|invalid parameter)|(not available|failed|0x80070057|invalid parameter)[\\s\\S]*whpx",
            ),
            entry("QMP_CLOSED", "qmp[\\s\\S]*closed|closed[\\s\\S]*qmp"),
            entry(
                "HOST_MEMORY_LIMIT",
                "limit-hostmemory|bytes of host memory[\\s\\S]*would pass the consumer's limit|would pass the consumer's limit[\\s\\S]*bytes of host memory",
            ),
            entry(
                "LOW_MEMORY_HINT",
                "out of memory|cannot allocate|out-of-host-memory|outofmemory|error_out_of_host_memory",
            ),
        ],
    }
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_compile_and_match_six_signatures_10k() {
    const ITERATIONS: u32 = 10_000;
    let catalog = six_signature_catalog();
    let line = "reims-vgpu: warning: no physical device below the floor, precision loss";
    let started = Instant::now();
    let mut hits = 0usize;
    for _ in 0..ITERATIONS {
        // Cloning per iteration models the app decoding a fresh catalog from
        // JSON before every compile.
        let compiled = catalog.clone().compile().expect("catalog compiles");
        hits += compiled
            .entries()
            .filter(|entry| entry.matches(black_box(line)))
            .count();
    }
    let elapsed = started.elapsed();
    println!(
        "compile+match 6-signature catalog x{ITERATIONS}: {elapsed:?} ({} hits)",
        black_box(hits)
    );
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_page_600_line_buffer() {
    const ITERATIONS: u32 = 1_000;
    let mut buffer = LogBuffer::new(600);
    for index in 0..600u32 {
        buffer.push(format!(
            "line {index}: stamp wait / reims-vgpu: frame={index}"
        ));
        if index % 10 == 0 {
            buffer.push(format!(
                "line {index}: stamp wait / reims-vgpu: frame={index}"
            ));
        }
    }
    let started = Instant::now();
    let mut total = 0usize;
    for _ in 0..ITERATIONS {
        total += black_box(buffer.page(0, 600)).len();
    }
    let elapsed = started.elapsed();
    println!("page 600-line buffer x{ITERATIONS}: {elapsed:?} ({total} bytes)");
}
