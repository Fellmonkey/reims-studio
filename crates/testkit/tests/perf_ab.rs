//! A/B timing measurements for the source scanner and the platform-parity
//! scan.
//!
//! These are plain `#[test]` measurements that only print elapsed time, so
//! the regular suite stays quiet and fast; run them by hand and compare the
//! printed numbers across a change:
//!
//! ```text
//! cargo test -p reims-testkit --test perf_ab -- --ignored --nocapture
//! ```
//!
//! No assertions on time: machine noise would make them flaky.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reims_testkit::source::strip_cfg_test_regions;
use reims_testkit::workspace_root;

/// Rounds per measurement; the fastest run is reported so one scheduling
/// hiccup cannot dominate the number.
const ROUNDS: u32 = 7;

fn workspace() -> PathBuf {
    workspace_root(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under `crates/<crate>/src`, the corpus the parity scan
/// and the architecture ratchets read.
fn source_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.join("crates")];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && path
                    .ancestors()
                    .any(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Runs `measure` [`ROUNDS`] times and returns the fastest elapsed time
/// together with the last result.
fn best_of(mut measure: impl FnMut() -> usize) -> (Duration, usize) {
    let mut best = Duration::MAX;
    let mut result = 0;
    for _ in 0..ROUNDS {
        let started = Instant::now();
        result = black_box(measure());
        best = best.min(started.elapsed());
    }
    (best, result)
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_cfg_test_stripping_workspace_corpus() {
    let root = workspace();
    let sources: Vec<String> = source_files(&root)
        .iter()
        .map(|path| std::fs::read_to_string(path).expect("read workspace source"))
        .collect();
    let bytes: usize = sources.iter().map(String::len).sum();
    let (best, kept) = best_of(|| {
        sources
            .iter()
            .map(|text| strip_cfg_test_regions(text).len())
            .sum()
    });
    println!(
        "strip_cfg_test_regions x{ROUNDS} over {} files / {bytes} bytes: best {best:?} (kept {kept} bytes)",
        sources.len()
    );
}

#[test]
#[ignore = "timing measurement; run with --ignored --nocapture"]
fn measure_platform_parity_scan_workspace_corpus() {
    let root = workspace();
    // Warm the page cache and the manifest parse before timing.
    let _ = reims_testkit::parity::check(&root);
    let (best, clean) = best_of(|| usize::from(reims_testkit::parity::check(&root).is_clean()));
    println!("parity::check x{ROUNDS} over the workspace: best {best:?} (clean: {clean})");
}
