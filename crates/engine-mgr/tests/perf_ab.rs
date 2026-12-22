//! Before/after measurements for the engine-manager I/O findings.
//!
//! Ignored by default because the fixture is 64 MiB. Run the whole file with:
//!
//! ```text
//! cargo test -p reims-engine-mgr --test perf_ab -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Every measurement prints the elapsed time and the peak heap the operation
//! added on top of the fixture, so a buffer-size change is visible even when
//! the wall clock is noisy. `std::io::copy`'s stack buffer does not appear in
//! the heap number; the copy/cache findings are judged by elapsed time.

#![expect(
    clippy::expect_used,
    reason = "measurement helpers abort the run when the 64 MiB fixture cannot be written"
)]
#![expect(
    unsafe_code,
    reason = "the measurement harness wraps the system allocator to report peak heap bytes"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use reims_engine_mgr::{sha256_file, unpack_tar_zst, unpack_verified_tar_zst, verify_archive};

/// Uncompressed size of the generated fixture archive.
const FIXTURE_BYTES: usize = 64 * 1024 * 1024;
/// Size of one archive member.
const ENTRY_BYTES: usize = 1024 * 1024;
/// Members per directory, so extraction hits the same parent repeatedly.
const ENTRIES_PER_DIR: usize = 16;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Tracked;

fn record(size: usize) {
    let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

// SAFETY: `Tracked` delegates every allocation operation to `System`, the
// platform allocator, and only adds atomic bookkeeping. It returns exactly the
// pointers `System` returned, so every `GlobalAlloc` invariant (non-null on
// success, layout-compatible deallocation) is the system allocator's.
unsafe impl GlobalAlloc for Tracked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` is the valid layout `GlobalAlloc::alloc` received.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` is the valid layout `GlobalAlloc::alloc_zeroed`
        // received.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller passes a pointer and layout this allocator
        // returned from `alloc`/`alloc_zeroed`/`realloc`, which `System`
        // allocated and which was not freed yet.
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller passes a live pointer from this allocator with its
        // original layout, and `new_size` is positive per `GlobalAlloc`.
        let new_pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            record(new_size);
        }
        new_pointer
    }
}

#[global_allocator]
static ALLOCATOR: Tracked = Tracked;

/// Runs `operation`, printing its elapsed time and extra peak heap.
fn measure<T>(label: &str, operation: impl FnOnce() -> T) -> T {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let start = Instant::now();
    let value = operation();
    let elapsed = start.elapsed();
    let peak = PEAK.load(Ordering::Relaxed) - base;
    println!("{label}: {elapsed:?} elapsed, {peak} B extra peak heap");
    value
}

fn write_fixture_archive(path: &Path) {
    let file = std::fs::File::create(path).expect("create fixture archive");
    let encoder = zstd::stream::write::Encoder::new(file, 1).expect("zstd encoder");
    let mut tar = tar::Builder::new(encoder);
    let mut chunk = vec![0_u8; ENTRY_BYTES];
    let mut state = 0x1234_5678_u32;
    for index in 0..(FIXTURE_BYTES / ENTRY_BYTES) {
        for byte in &mut chunk {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = state.to_le_bytes()[3];
        }
        let mut header = tar::Header::new_gnu();
        header.set_size(ENTRY_BYTES as u64);
        header.set_mode(0o644);
        header.set_cksum();
        let name = format!(
            "payload/dir-{}/engine-{index:04}.bin",
            index / ENTRIES_PER_DIR
        );
        tar.append_data(&mut header, name, chunk.as_slice())
            .expect("append fixture entry");
    }
    let encoder = tar.into_inner().expect("finish tar");
    encoder.finish().expect("finish zstd");
}

fn digest(path: &Path) -> String {
    sha256_file(path).expect("digest fixture")
}

#[test]
#[ignore = "64 MiB fixture; run with --ignored --nocapture --test-threads=1"]
fn hash_unpack_and_verify_64_mib() {
    let directory = tempfile::tempdir().expect("temp dir");
    let archive = directory.path().join("engine.tar.zst");
    write_fixture_archive(&archive);
    let size = std::fs::metadata(&archive).expect("fixture size").len();
    println!("fixture: {FIXTURE_BYTES} B uncompressed, {size} B on disk");
    let expected = digest(&archive);

    for round in 0..2 {
        measure(&format!("sha256_file round {round}"), || digest(&archive));
    }
    for round in 0..2 {
        let destination = directory.path().join(format!("unpack-{round}"));
        measure(&format!("unpack_tar_zst round {round}"), || {
            unpack_tar_zst(&archive, &destination).expect("unpack");
        });
    }
    for round in 0..2 {
        let destination = directory.path().join(format!("two-pass-{round}"));
        measure(&format!("verify_archive + unpack round {round}"), || {
            verify_archive(&archive, &expected).expect("verify");
            unpack_tar_zst(&archive, &destination).expect("unpack");
        });
    }
    for round in 0..2 {
        let destination = directory.path().join(format!("single-pass-{round}"));
        measure(&format!("unpack_verified_tar_zst round {round}"), || {
            unpack_verified_tar_zst(&archive, &destination, &expected).expect("verified unpack");
        });
    }
}
