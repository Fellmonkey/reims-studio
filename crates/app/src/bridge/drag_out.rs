//! Drag-out exchange protocol between the launcher and the engine window.
//!
//! The launcher stages a guest drag's files inside the engine's exchange
//! directory and writes small generation-stamped files there: `request`
//! (`gen=<n>` then one absolute staged path a line) and, once the files are
//! whole, `ready` (`gen=<n>`). The engine records the generation it takes in
//! `taken` and ends the drag in `result` (`dropped` or `cancelled`). Only the
//! newest generation may stamp `ready`, so a slower upload superseded by a
//! newer drag cannot mark an older request ready. The engine contract lives in
//! `crates/reims-vgpu-window/src/drag_out.rs`; this module is host-OS-neutral
//! and does only the launcher's side of the files.

use std::path::{Path, PathBuf};

/// Serializes publishing a drag-out request: the newest generation is written under this lock,
/// which is never held across a wait. The engine takes the request file and records which
/// generation it took in `taken`, and the launcher watches for the engine's `result`.
pub(super) static DRAG_OUT_FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The newest drag-out generation the launcher published.
pub(super) static DRAG_OUT_CURRENT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Serializes drag-out tests that share the process-wide generation counter.
#[cfg(test)]
pub(super) static DRAG_OUT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The `gen=<n>` a generation-stamped exchange file starts with.
pub(super) fn exchange_generation(text: &str) -> Option<u64> {
    text.lines()
        .next()?
        .trim()
        .strip_prefix("gen=")?
        .parse()
        .ok()
}

/// Writes the launcher's `request` for `generation`: its generation, then one staged path a
/// line. Atomic (a temp file then a rename over `request`), so the engine never reads half.
pub(super) fn publish_drag_out_request(exchange: &Path, generation: u64, files: &[PathBuf]) {
    let _ = std::fs::create_dir_all(exchange);
    let mut text = format!("gen={generation}\n");
    for file in files {
        text.push_str(&file.display().to_string());
        text.push('\n');
    }
    let tmp = exchange.join(format!("request.tmp-{generation}"));
    if std::fs::write(&tmp, &text).is_err() {
        return;
    }
    replace_file(&tmp, &exchange.join("request"));
}

/// Moves `tmp` over `dest`, retrying briefly while a reader holds `dest` open and replacing it
/// outright if the rename keeps failing.
fn replace_file(tmp: &Path, dest: &Path) {
    for _ in 0..40 {
        if std::fs::rename(tmp, dest).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = std::fs::remove_file(dest);
    let _ = std::fs::rename(tmp, dest);
    let _ = std::fs::remove_file(tmp);
}

/// Writes the launcher's `ready` for `generation` atomically. The caller holds
/// `DRAG_OUT_FILES` (or is the generation's own hand-off before anyone can
/// supersede it).
pub(super) fn write_drag_out_ready(exchange: &Path, generation: u64) {
    let tmp = exchange.join(format!("ready.tmp-{generation}"));
    if std::fs::write(&tmp, format!("gen={generation}\n")).is_ok() {
        replace_file(&tmp, &exchange.join("ready"));
    }
}

/// Marks the newest drag's staged files as whole: only the current generation
/// may stamp `ready`, so a slow upload that a newer drag superseded cannot
/// overwrite the newer generation's readiness.
pub(super) fn mark_drag_out_ready(exchange: &Path, generation: u64) {
    let _publish = DRAG_OUT_FILES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if DRAG_OUT_CURRENT.load(std::sync::atomic::Ordering::Acquire) != generation {
        return;
    }
    write_drag_out_ready(exchange, generation);
}

/// Takes the engine's `result` when it is for `generation`: renames the file aside first, so a
/// later drag's result is not lost, and puts back one that was not ours.
pub(super) fn take_drag_out_result(exchange: &Path, generation: u64) -> Option<bool> {
    let result = exchange.join("result");
    let claimed = exchange.join(format!("result.claimed-{generation}"));
    let _ = std::fs::remove_file(&claimed);
    if std::fs::rename(&result, &claimed).is_err() {
        return None;
    }
    let text = std::fs::read_to_string(&claimed).unwrap_or_default();
    let mut lines = text.lines();
    let got = lines
        .next()
        .and_then(|line| line.trim().strip_prefix("gen="))
        .and_then(|value| value.parse::<u64>().ok());
    let verdict = lines.next().map(str::trim);
    if got == Some(generation) {
        let _ = std::fs::remove_file(&claimed);
        return match verdict {
            Some("dropped") => Some(true),
            Some("cancelled") => Some(false),
            _ => None,
        };
    }
    // Another drag's result: put it back for that drag's thread unless a newer one is there.
    if !result.exists() {
        let _ = std::fs::rename(&claimed, &result);
    } else {
        let _ = std::fs::remove_file(&claimed);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_replaces_a_stale_generation_and_leaves_no_temp_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let exchange = directory.path();
        std::fs::write(exchange.join("ready"), "gen=1\n").expect("stale ready");
        write_drag_out_ready(exchange, 2);
        assert_eq!(
            std::fs::read_to_string(exchange.join("ready")).expect("ready"),
            "gen=2\n"
        );
        assert!(!exchange.join("ready.tmp-2").exists());
    }
}
