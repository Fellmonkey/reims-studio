//! Bench-only surface (feature `bench-api`): opaque wrappers around the
//! log-pane hot path so the criterion targets can measure the real
//! crate-private code without making launcher state public.
//!
//! Compiled only for `cargo bench --features bench-api`; never part of a
//! shipped build.

use std::path::Path;

use reims_core::prelude::{HostOs, Settings};

use crate::Studio;
use crate::qimg;

/// A booted launcher state on a scratch root, seeded for one bench.
pub struct LogBench {
    studio: Studio,
}

impl LogBench {
    /// Boots on `root` with English pinned, so no number depends on the
    /// host language.
    #[must_use]
    pub fn new(root: &Path) -> Self {
        let settings = Settings::for_host(HostOs::current());
        let mut studio = crate::boot::boot_from(root.to_path_buf(), settings, None).0;
        studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
        Self { studio }
    }

    /// Fills the App tab past its 256-entry ring cap with distinct lines
    /// plus one repeated line (the `(xN)` collapse path), then refreshes
    /// the filter.
    pub fn seed_app_log(&mut self, count: usize) {
        for index in 0..count {
            self.studio.push_log(format!(
                "line {index}: stamp wait / reims-vgpu: frame={index}"
            ));
        }
        for _ in 0..3 {
            self.studio.push_log("repeated line");
        }
        self.recompute();
    }

    /// Switches to the QEMU tab with `count` retained file lines, then
    /// refreshes the filter.
    pub fn seed_file_tail(&mut self, count: usize) {
        self.studio.logs_ui.tab = crate::log_view::LogTab::Qemu;
        let lines: Vec<String> = (0..count)
            .map(|index| format!("file line {index}: stamp wait / qmp status"))
            .collect();
        self.studio.logs_ui.tails[0].seed(lines, String::new(), 0);
        self.studio.logs_ui.tails_loaded[0] = true;
        self.recompute();
    }

    /// One tick's filter refresh (a key check no-op once the inputs are
    /// unchanged).
    pub fn recompute(&mut self) {
        crate::log_view::recompute_log_filter(&mut self.studio);
    }

    /// The pane body the view builds every frame (cached across frames).
    #[must_use]
    pub fn pane_body(&self) -> String {
        crate::log_view::pane_body(&self.studio).text
    }

    /// The same pane text built without any cache.
    #[must_use]
    pub fn pane_text_uncached(&self) -> String {
        crate::log_view::visible_lines(&self.studio).join("\n")
    }

    /// The lines the pane renders.
    #[must_use]
    pub fn visible_lines(&self) -> Vec<String> {
        crate::log_view::visible_lines(&self.studio)
    }
}

/// One `qemu-img -p` progress stream fed through the real tail parser
/// (`qimg::progress_from_chunk`): the `qimg_progress` bench drives this so
/// it measures the shipping parser instead of a hand-copied mirror that
/// can drift from it.
pub struct QimgProgressBench {
    buffer: Vec<u8>,
}

impl QimgProgressBench {
    /// An empty progress stream.
    #[must_use]
    pub fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    /// Feeds one stdout chunk and answers the freshest permille it
    /// spells, exactly like the convert progress loop.
    pub fn feed(&mut self, chunk: &[u8]) -> Option<u64> {
        qimg::progress_from_chunk(&mut self.buffer, chunk)
    }

    /// Bytes retained for the next read (the bounded tail).
    #[must_use]
    pub fn retained(&self) -> usize {
        self.buffer.len()
    }
}

impl Default for QimgProgressBench {
    fn default() -> Self {
        Self::new()
    }
}

/// The real percentage parser (`qimg::progress_permille`), for the
/// bench's pre-fix reference shape.
#[must_use]
pub fn qimg_progress_permille(text: &str) -> Option<u64> {
    qimg::progress_permille(text)
}
