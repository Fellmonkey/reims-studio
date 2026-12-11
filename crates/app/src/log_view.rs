//! Pure log-view logic for the dashboard log panel: line classification,
//! filtering/paging and the file-tail accumulator. No IO, no UI — handlers
//! feed it text and bytes, tests drive it directly.

use std::collections::VecDeque;

/// `iced` id of the dashboard log scroll area, shared by the view (which
/// sets it) and the handlers (which snap it to the end).
pub(crate) const LOG_SCROLL_ID: &str = "studio-log-scroll";

/// One dashboard log tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogTab {
    /// The launcher's own in-memory buffer.
    App,
    /// `reims-ctl/vms/<name>/logs/qemu.log`.
    Qemu,
    /// `reims-ctl/vms/<name>/logs/serial.log`.
    Serial,
}

impl LogTab {
    /// Tab at a tabs-row position (`App` for any out-of-range index).
    #[must_use]
    pub(crate) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Qemu,
            2 => Self::Serial,
            _ => Self::App,
        }
    }

    /// Index into the two file tails (`Qemu`/`Serial`), or `None` for the
    /// in-memory App buffer.
    #[must_use]
    pub(crate) const fn file_index(self) -> Option<usize> {
        match self {
            Self::App => None,
            Self::Qemu => Some(0),
            Self::Serial => Some(1),
        }
    }
}

/// Coarse severity of one log line, for errors-only filtering and the
/// unseen-errors badge. Heuristic, derived from the text only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogLevel {
    /// Anything else.
    Info,
    /// A warning-word line.
    Warn,
    /// An error-word line or a known failure signature.
    Error,
}

const ERROR_WORDS: &[&str] = &["error", "failed", "fatal", "panic"];
const WARN_WORDS: &[&str] = &["warn", "warning"];

/// Whether `word` occurs in `lower` (already lowercased) bounded by
/// non-ASCII-alphanumeric characters or the ends of the line. Underscores
/// and hyphens count as boundaries, so `VK_ERROR_DEVICE_LOST` matches
/// `error` while `terror` does not.
fn has_word(lower: &str, word: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut from = 0usize;
    while let Some(found) = lower[from..].find(word) {
        let start = from + found;
        let end = start + word.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

/// Classifies one log line.
///
/// Known failure signatures ([`crate::diagnostics::line_has_signature`])
/// and the error words `error|failed|fatal|panic` (ASCII word boundaries)
/// make it [`LogLevel::Error`]; `warn|warning` makes it [`LogLevel::Warn`].
/// A line mentioning `precision` is never an error: that wording is a
/// known false-positive context for the graphics-floor signature (the
/// same exclusion [`crate::diagnostics::analyze_logs`] applies), so such
/// lines can still be warnings but never errors.
#[must_use]
pub(crate) fn classify_line(text: &str) -> LogLevel {
    let lower = text.to_lowercase();
    let precision = lower.contains("precision");
    if !precision
        && (crate::diagnostics::line_has_signature(&lower)
            || ERROR_WORDS.iter().any(|word| has_word(&lower, word)))
    {
        return LogLevel::Error;
    }
    if WARN_WORDS.iter().any(|word| has_word(&lower, word)) {
        return LogLevel::Warn;
    }
    LogLevel::Info
}

/// Indices of the lines surviving `query` (case-insensitive substring,
/// matched on the logical line text — duplicate `(xN)` suffixes are
/// display-only and never searched) and the errors-only toggle.
pub(crate) fn filter_indices<'a>(
    lines: impl Iterator<Item = &'a str> + Clone,
    query: &str,
    errors_only: bool,
) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    lines
        .enumerate()
        .filter(|(_, line)| {
            if errors_only && classify_line(line) != LogLevel::Error {
                return false;
            }
            needle.is_empty() || line.to_lowercase().contains(&needle)
        })
        .map(|(index, _)| index)
        .collect()
}

/// The `page`-th slice of `indices` of length `page_size`, clamping an
/// out-of-range page to the last page (page 0 when empty). A zero
/// `page_size` yields an empty slice.
pub(crate) fn page_slice(indices: &[usize], page: usize, page_size: usize) -> &[usize] {
    if page_size == 0 || indices.is_empty() {
        return &[];
    }
    let last_page = (indices.len() - 1) / page_size;
    let page = page.min(last_page);
    let start = page * page_size;
    let end = (start + page_size).min(indices.len());
    &indices[start..end]
}

/// Rows that fit the match pager at `height_px`: roughly one 16px row
/// per line, clamped so tiny and huge panes still page sensibly.
#[must_use]
pub(crate) fn visible_page_size(height_px: f32) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "height_px is clamped to 120..=520 before this divides it by the 16px row pitch, so the quotient is a small positive count"
    )]
    let rows = (height_px / 16.0) as usize;
    rows.clamp(5, 200)
}

/// Number of pages of `page_size` in `indices` (0 when empty).
#[must_use]
pub(crate) fn page_count(indices_len: usize, page_size: usize) -> usize {
    if indices_len == 0 || page_size == 0 {
        0
    } else {
        indices_len.div_ceil(page_size)
    }
}

/// Retained-line cap of a [`FileTail`].
pub(crate) const MAX_RETAINED_LINES: usize = 2000;
/// Retained-byte cap of a [`FileTail`] (4 MiB of line text).
pub(crate) const MAX_RETAINED_BYTES: usize = 4 * 1024 * 1024;
/// A single line longer than this is dropped whole, never partially kept.
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024;

/// Most lines the log pane builds into its single text widget outside
/// search paging. The pane renders one joined `text()` block: with the
/// full 2000-line retained tail, every redraw (each 250 ms tick while
/// the VM runs, and every scroll event while the scrollbar is dragged)
/// re-clones, re-joins and re-lays-out the whole block on the software
/// renderer, which is what made the scrollbar lag. Retained lines are
/// untouched — copy-all and search still see everything, and search
/// paging already bounds its pages — only the built widget is capped
/// to the newest lines, with a "showing last N" badge in the view.
pub(crate) const LOG_RENDER_CAP: usize = 600;

/// The `[start, end)` slice of `total` candidate lines the pane
/// renders: everything while searching (the match pager already
/// bounds a page) or at/below [`LOG_RENDER_CAP`], otherwise the last
/// `LOG_RENDER_CAP` lines. Follow-independent on purpose: follow
/// flips off on the first scrollbar movement, so a follow-only cap
/// would restore the full render exactly mid-drag; lines older than
/// the window stay reachable through search and copy-all.
#[must_use]
pub(crate) const fn log_render_range(total: usize, searching: bool) -> (usize, usize) {
    if searching || total <= LOG_RENDER_CAP {
        (0, total)
    } else {
        (total - LOG_RENDER_CAP, total)
    }
}

/// Accumulator for one tailed log file: complete lines retained under a
/// line/byte cap, the trailing partial line carried between chunks, and
/// the byte offset the next chunk should start from.
#[derive(Debug, Clone, Default)]
pub(crate) struct FileTail {
    /// Byte offset just past everything consumed so far.
    pub(crate) offset: u64,
    /// Trailing partial line (no newline yet), carried to the next chunk.
    pub(crate) partial: String,
    /// Complete retained lines, oldest first.
    pub(crate) lines: VecDeque<String>,
    /// Sum of retained line lengths (plus one newline byte each).
    pub(crate) retained_bytes: usize,
    /// The file shrank below `offset` and the accumulator was reset.
    pub(crate) truncated: bool,
    /// An oversize line is being skipped until its newline.
    skipping_oversize: bool,
}

impl FileTail {
    /// An empty accumulator at offset 0.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Drops every retained line and the partial, back to offset 0.
    pub(crate) fn reset(&mut self) {
        self.offset = 0;
        self.partial.clear();
        self.lines.clear();
        self.retained_bytes = 0;
        self.skipping_oversize = false;
    }

    /// Seeds the accumulator from an initial-tail read: `lines` are the
    /// complete lines, `partial` the trailing fragment, `offset` just
    /// past the last byte read. Caps apply exactly as for live appends.
    pub(crate) fn seed(&mut self, lines: Vec<String>, partial: String, offset: u64) {
        self.reset();
        self.truncated = false;
        self.offset = offset;
        // The line-length cap applies to seeds exactly as to live
        // appends (`apply_chunk`): an oversize seeded line is dropped
        // whole, and an oversize trailing fragment enters the same
        // skipping state instead of sitting in `partial` unbounded
        // until the next chunk happens to arrive.
        if partial.len() > MAX_LINE_BYTES {
            self.skipping_oversize = true;
        } else {
            self.partial = partial;
        }
        for line in lines {
            if line.len() <= MAX_LINE_BYTES {
                self.push_line(line);
            }
        }
    }

    /// Appends one chunk read starting at the current `offset`.
    ///
    /// `file_size` is the size observed when the chunk was read: below
    /// the current offset the file was truncated/replaced, so the
    /// accumulator resets (and flags `truncated`) before the chunk is
    /// applied from the new start. Returns how many complete lines were
    /// newly retained.
    pub(crate) fn apply_chunk(&mut self, chunk: &[u8], file_size: u64) -> usize {
        if file_size < self.offset {
            self.reset();
            self.truncated = true;
        }
        self.offset = self.offset.saturating_add(chunk.len() as u64);
        let text = String::from_utf8_lossy(chunk);
        let mut added = 0usize;
        for segment in text.split_inclusive('\n') {
            if self.skipping_oversize {
                if segment.ends_with('\n') {
                    self.skipping_oversize = false;
                }
                continue;
            }
            if let Some(line) = segment.strip_suffix('\n') {
                let mut complete = std::mem::take(&mut self.partial);
                complete.push_str(line.trim_end_matches('\r'));
                if complete.len() > MAX_LINE_BYTES {
                    continue;
                }
                if self.push_line(complete) {
                    added += 1;
                }
            } else {
                self.partial.push_str(segment);
                if self.partial.len() > MAX_LINE_BYTES {
                    self.partial.clear();
                    self.skipping_oversize = true;
                }
            }
        }
        added
    }

    /// Pushes one complete line under the caps; returns false when the
    /// line alone busts the caps (dropped whole).
    fn push_line(&mut self, line: String) -> bool {
        let cost = line.len() + 1;
        if cost > MAX_RETAINED_BYTES {
            return false;
        }
        self.retained_bytes += cost;
        self.lines.push_back(line);
        while self.lines.len() > MAX_RETAINED_LINES || self.retained_bytes > MAX_RETAINED_BYTES {
            match self.lines.pop_front() {
                Some(evicted) => self.retained_bytes -= evicted.len() + 1,
                None => break,
            }
        }
        true
    }

    /// Retained lines as a sliceable vector copy (oldest first).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn lines_vec(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }

    /// Retained text, one line per row (no trailing newline).
    #[must_use]
    pub(crate) fn text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    /// Builds an accumulator from raw initial-read bytes: complete lines
    /// split and pushed, the trailing fragment kept as the partial.
    fn from_bytes(bytes: &[u8], offset: u64) -> Self {
        let text = String::from_utf8_lossy(bytes);
        let mut lines = Vec::new();
        let mut partial = String::new();
        for segment in text.split_inclusive('\n') {
            if let Some(line) = segment.strip_suffix('\n') {
                lines.push(line.trim_end_matches('\r').to_owned());
            } else {
                partial.push_str(segment);
            }
        }
        let mut tail = Self::new();
        tail.seed(lines, partial, offset);
        tail
    }
}

impl FileTail {
    /// Accumulator seeded from [`crate::diagnostics::initial_tail`] bytes
    /// already aligned to a line boundary (the first complete line starts
    /// the retained window).
    #[must_use]
    pub(crate) fn from_initial(bytes: &[u8], offset: u64) -> Self {
        Self::from_bytes(bytes, offset)
    }
}

/// Counts lines the way a text block renders them: `\n`-terminated lines
/// plus one trailing partial line; the empty text has none.
#[must_use]
pub(crate) fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let terminated = text.bytes().filter(|byte| *byte == b'\n').count();
    if text.ends_with('\n') {
        terminated
    } else {
        terminated + 1
    }
}

/// Whether copying `lines`/`bytes` is large enough to deserve the
/// confirmation modal instead of a silent clipboard write.
#[must_use]
pub(crate) const fn is_large_copy(lines: usize, bytes: usize) -> bool {
    lines >= 500 || bytes >= 64 * 1024
}

/// Lines the log pane renders for the active tab, from the handler-built
/// filtered cache: paged when a search query is active, otherwise the
/// last [`LOG_RENDER_CAP`] of the filtered set (see
/// [`log_render_range`]). The App tab prepends its vm-launch section
/// when that file has content. Shared by the view and Copy visible so
/// what is shown is exactly what copies; copy-all and search still
/// cover the whole retained set. Pure over `studio` state — no
/// filtering is recomputed here.
#[must_use]
pub(crate) fn visible_lines(studio: &crate::Studio) -> Vec<String> {
    let ui = &studio.logs_ui;
    let page_size = visible_page_size(ui.height_px);
    let searching = !ui.query.trim().is_empty();
    let shown: &[usize] = if searching {
        page_slice(&ui.filtered_cache, ui.match_page, page_size)
    } else {
        &ui.filtered_cache
    };
    let (range_start, range_end) = log_render_range(shown.len(), searching);
    let shown = &shown[range_start..range_end];
    let mut lines: Vec<String> = match ui.tab.file_index() {
        Some(index) => shown
            .iter()
            .filter_map(|i| ui.tails[index].lines.get(*i).cloned())
            .collect(),
        None => {
            let entries: Vec<String> = studio
                .logs
                .entries()
                .map(|(text, repeats)| {
                    if repeats == 1 {
                        text.to_owned()
                    } else {
                        format!("{text} (x{repeats})")
                    }
                })
                .collect();
            shown
                .iter()
                .filter_map(|i| entries.get(*i).cloned())
                .collect()
        }
    };
    if ui.tab == LogTab::App && !ui.vm_launch_text.trim().is_empty() {
        // The vm-launch section bypasses the retained-tail caps (its
        // text is one bounded initial-tail read), so the render cap
        // applies here too: only the newest LOG_RENDER_CAP launch
        // lines are built per frame. Copy-all still carries the full
        // section text.
        let mut launch_lines: Vec<String> = ui
            .vm_launch_text
            .trim_end_matches(['\n', '\r'])
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        if launch_lines.len() > LOG_RENDER_CAP {
            launch_lines.drain(..launch_lines.len() - LOG_RENDER_CAP);
        }
        let mut section: Vec<String> = vec![studio.locale.tr("dash-log-vm-launch"), String::new()];
        section.extend(launch_lines);
        section.push(String::new());
        section.append(&mut lines);
        lines = section;
    }
    lines
}

/// Whether copying `text` trips [`is_large_copy`].
#[must_use]
pub(crate) fn needs_large_copy_guard(text: &str) -> bool {
    is_large_copy(count_lines(text), text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifier_marks_error_words() {
        for line in [
            "something failed badly",
            "an ERROR occurred",
            "fatal: boom",
            "a panic in the worker thread",
            "error:",
            "x (error)",
            "vk_error_device_lost",
        ] {
            assert_eq!(classify_line(line), LogLevel::Error, "{line}");
        }
    }

    #[test]
    fn classifier_respects_word_boundaries() {
        for line in ["terror in the logs", "errors were handled", "failedly"] {
            assert_ne!(classify_line(line), LogLevel::Error, "{line}");
        }
        assert_eq!(classify_line("terror"), LogLevel::Info);
    }

    #[test]
    fn classifier_marks_warnings_and_plain_info() {
        assert_eq!(classify_line("a warning sign"), LogLevel::Warn);
        assert_eq!(classify_line("WARN: slow"), LogLevel::Warn);
        assert_eq!(classify_line("ordinary startup complete"), LogLevel::Info);
        // "warn" inside a longer word is not a warning.
        assert_eq!(classify_line("swarm of bees"), LogLevel::Info);
    }

    #[test]
    fn classifier_marks_every_diagnostics_signature() {
        for line in [
            "reims-vgpu: VK_ERROR_DEVICE_LOST",
            "device lost while submitting",
            "Limit-HostMemory { held: 1 }",
            "whpx failed to initialize",
            "qmp channel closed",
            "No physical device found",
            "incompatible driver detected",
            "below the floor for vulkan",
            "out of memory in guest",
            "cannot allocate framebuffer",
            "engine: out-of-host-memory",
        ] {
            assert_eq!(classify_line(line), LogLevel::Error, "{line}");
        }
    }

    #[test]
    fn classifier_precision_lines_are_never_errors() {
        assert_eq!(
            classify_line("precision report: no physical device and below the floor"),
            LogLevel::Info
        );
        assert_ne!(classify_line("precision: device lost"), LogLevel::Error);
    }

    #[test]
    fn classifier_matches_diagnostics_pins() {
        // The same bodies analyze_logs reports must classify as errors,
        // line by line; ordinary lines must not.
        let error_lines = [
            "low: out of memory",
            "whpx failed with invalid parameter",
            "qmp channel closed",
            "Limit-HostMemory refused",
            "cannot allocate again",
            "device lost and vkerror_device_lost again",
            "No physical device found",
        ];
        for line in error_lines {
            assert_eq!(classify_line(line), LogLevel::Error, "{line}");
        }
        for line in [
            "rt-host-bytes-most 123",
            "rt-refused-limit 1",
            "ordinary startup complete",
        ] {
            assert_eq!(classify_line(line), LogLevel::Info, "{line}");
        }
    }

    #[test]
    fn filter_is_case_insensitive_and_honors_errors_only() {
        let lines: Vec<String> = ["Alpha", "beta ERROR", "gamma", "alpha again"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            filter_indices(lines.iter().map(String::as_str), "ALPHA", false),
            vec![0, 3]
        );
        assert_eq!(
            filter_indices(lines.iter().map(String::as_str), "", true),
            vec![1]
        );
        assert_eq!(
            filter_indices(lines.iter().map(String::as_str), "beta", true),
            vec![1]
        );
        assert_eq!(
            filter_indices(lines.iter().map(String::as_str), "beta", false),
            vec![1]
        );
        assert!(filter_indices(lines.iter().map(String::as_str), "zzz", false).is_empty());
        assert_eq!(
            filter_indices(lines.iter().map(String::as_str), " ", false),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn filter_counts_duplicate_logical_lines_once() {
        // App entries collapse repeats before filtering: one logical
        // line is one match however often it repeated.
        let logical = ["stamp wait", "other"];
        assert_eq!(
            filter_indices(logical.iter().copied(), "stamp", false),
            vec![0]
        );
    }

    #[test]
    fn page_slice_clamps_pages_and_handles_edges() {
        let indices: Vec<usize> = (0..10).collect();
        assert_eq!(page_slice(&indices, 0, 3), &[0, 1, 2]);
        assert_eq!(page_slice(&indices, 3, 3), &[9]);
        assert_eq!(page_slice(&indices, 99, 3), &[9]);
        assert!(page_slice(&indices, 0, 0).is_empty());
        assert!(page_slice(&[], 0, 5).is_empty());
        let exact: Vec<usize> = (0..6).collect();
        assert_eq!(page_slice(&exact, 1, 3), &[3, 4, 5]);
        assert_eq!(page_slice(&exact, 2, 3), &[3, 4, 5]);
        assert_eq!(page_count(10, 3), 4);
        assert_eq!(page_count(0, 3), 0);
        assert_eq!(page_count(10, 0), 0);
    }

    #[test]
    fn tail_appends_and_carries_partial_between_chunks() {
        let mut tail = FileTail::new();
        assert_eq!(tail.apply_chunk(b"one\ntw", 6), 1);
        assert_eq!(tail.lines_vec(), vec!["one"]);
        assert_eq!(tail.partial, "tw");
        assert_eq!(tail.offset, 6);
        assert_eq!(tail.apply_chunk(b"o\nthree\n", 14), 2);
        assert_eq!(tail.lines_vec(), vec!["one", "two", "three"]);
        assert_eq!(tail.partial, "");
        assert_eq!(tail.text(), "one\ntwo\nthree");
    }

    #[test]
    fn tail_splits_crlf_and_strips_carriage_returns() {
        let mut tail = FileTail::new();
        tail.apply_chunk(b"a\r\nb\r\n", 6);
        assert_eq!(tail.lines_vec(), vec!["a", "b"]);
    }

    #[test]
    fn tail_drops_oversize_lines_whole() {
        let mut tail = FileTail::new();
        let mut chunk = vec![b'x'; MAX_LINE_BYTES + 10];
        chunk.push(b'\n');
        chunk.extend_from_slice(b"after\n");
        let added = tail.apply_chunk(&chunk, chunk.len() as u64);
        assert_eq!(added, 1);
        assert_eq!(tail.lines_vec(), vec!["after"]);
        // An oversize line arriving across chunks is also dropped whole.
        let mut tail = FileTail::new();
        let first = vec![b'y'; MAX_LINE_BYTES + 5];
        tail.apply_chunk(&first, first.len() as u64);
        let second = b"more tail\nok\n";
        let size = (first.len() + second.len()) as u64;
        assert_eq!(tail.apply_chunk(second, size), 1);
        assert_eq!(tail.lines_vec(), vec!["ok"]);
    }

    #[test]
    fn tail_resets_when_the_file_shrinks() {
        let mut tail = FileTail::new();
        tail.apply_chunk(b"one\ntwo\n", 8);
        // File replaced by a shorter one, then new bytes arrive from 0.
        tail.apply_chunk(b"new\n", 4);
        assert!(tail.truncated);
        assert_eq!(tail.lines_vec(), vec!["new"]);
        assert_eq!(tail.offset, 4);
    }

    #[test]
    fn tail_caps_retained_lines_and_bytes_from_the_head() {
        let mut tail = FileTail::new();
        let mut chunk = Vec::new();
        for index in 0..2500 {
            chunk.extend_from_slice(format!("line-{index}\n").as_bytes());
        }
        tail.apply_chunk(&chunk, chunk.len() as u64);
        assert_eq!(tail.lines.len(), MAX_RETAINED_LINES);
        assert!(tail.lines_vec()[0].starts_with("line-500"));
        assert!(tail.retained_bytes <= MAX_RETAINED_BYTES);
    }

    #[test]
    fn tail_seed_applies_caps_and_from_initial_keeps_partial() {
        let tail = FileTail::from_initial(b"first\nsecond\npartial", 21);
        assert_eq!(tail.lines_vec(), vec!["first", "second"]);
        assert_eq!(tail.partial, "partial");
        assert_eq!(tail.offset, 21);

        let mut tail = FileTail::new();
        tail.seed(
            vec!["x".to_string(); MAX_RETAINED_LINES + 5],
            String::new(),
            9,
        );
        assert_eq!(tail.lines.len(), MAX_RETAINED_LINES);
        assert_eq!(tail.offset, 9);
    }

    /// Seed caps mirror live appends: a line over [`MAX_LINE_BYTES`] is
    /// dropped whole, and an oversize trailing fragment is not kept as
    /// the partial — the accumulator enters the oversize-skipping
    /// state until the line's newline, exactly like a chunked append.
    #[test]
    fn tail_seed_drops_oversize_lines_and_partial() {
        let mut tail = FileTail::new();
        tail.seed(
            vec![
                String::from("keep"),
                "x".repeat(MAX_LINE_BYTES + 1),
                String::from("also-kept"),
            ],
            "y".repeat(MAX_LINE_BYTES + 1),
            9,
        );
        assert_eq!(tail.lines_vec(), vec!["keep", "also-kept"]);
        assert!(tail.partial.is_empty(), "oversize partial is not retained");
        assert_eq!(tail.offset, 9);
        // The rest of the oversize line is skipped to its newline, then
        // ordinary lines land again.
        tail.apply_chunk(b"tail of oversize\nok\n", 9 + 20);
        assert_eq!(tail.lines_vec(), vec!["keep", "also-kept", "ok"]);
    }

    /// The vm-launch section obeys the same render cap as the retained
    /// tails: a launch log with more lines than [`LOG_RENDER_CAP`]
    /// shows only its newest lines per frame (header + blank + capped
    /// lines + blank), while the stored text stays whole for copy-all.
    #[test]
    fn visible_lines_caps_the_vm_launch_section() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        assert_eq!(studio.logs_ui.tab, LogTab::App);
        let launch: Vec<String> = (0..1000).map(|index| format!("launch-{index}")).collect();
        studio.logs_ui.vm_launch_text = launch.join("\n");
        let shown = visible_lines(&studio);
        // Header, blank, the newest LOG_RENDER_CAP lines, trailing blank;
        // the App buffer itself is empty in this fixture.
        assert_eq!(shown.len(), LOG_RENDER_CAP + 3);
        assert_eq!(shown[2], format!("launch-{}", 1000 - LOG_RENDER_CAP));
        assert_eq!(shown[shown.len() - 2], format!("launch-{}", 1000 - 1));
        assert!(
            studio.logs_ui.vm_launch_text.contains("launch-0\n"),
            "retained launch text is untouched by the render cap"
        );
    }

    #[test]
    fn large_copy_thresholds_are_exact() {
        assert!(!is_large_copy(499, 0));
        assert!(is_large_copy(500, 0));
        assert!(!is_large_copy(0, 65535));
        assert!(is_large_copy(0, 65536));
        assert!(!is_large_copy(499, 65535));
    }

    #[test]
    fn count_lines_handles_crlf_and_trailing_partial() {
        assert_eq!(count_lines(""), 0);
        assert_eq!(count_lines("one"), 1);
        assert_eq!(count_lines("one\n"), 1);
        assert_eq!(count_lines("one\ntwo\n"), 2);
        assert_eq!(count_lines("one\ntwo"), 2);
        assert_eq!(count_lines("one\r\ntwo\r\n"), 2);
        assert_eq!(count_lines("one\r\ntwo"), 2);
        assert!(needs_large_copy_guard(&"a\n".repeat(500)));
        assert!(!needs_large_copy_guard("short\n"));
    }

    /// Render-range edges: empty, below/at the cap, above it (the
    /// window ends at the newest line, so follow/snap-to-end keep
    /// working), and the searching bypass (the pager bounds pages).
    #[test]
    fn render_range_edges() {
        assert_eq!(log_render_range(0, false), (0, 0));
        assert_eq!(log_render_range(0, true), (0, 0));
        assert_eq!(log_render_range(10, false), (0, 10));
        assert_eq!(log_render_range(LOG_RENDER_CAP, false), (0, LOG_RENDER_CAP));
        assert_eq!(
            log_render_range(LOG_RENDER_CAP + 1, false),
            (1, LOG_RENDER_CAP + 1)
        );
        assert_eq!(
            log_render_range(MAX_RETAINED_LINES, false),
            (MAX_RETAINED_LINES - LOG_RENDER_CAP, MAX_RETAINED_LINES)
        );
        assert_eq!(
            log_render_range(MAX_RETAINED_LINES, true),
            (0, MAX_RETAINED_LINES)
        );
    }

    /// A full 2000-line file tail renders only its last
    /// [`LOG_RENDER_CAP`] lines — in follow and scrolled-up alike —
    /// while a search page stays exactly the pager's slice.
    #[test]
    fn visible_lines_caps_the_render_but_not_the_retained_tail() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.logs_ui.tab = LogTab::Qemu;
        let lines: Vec<String> = (0..MAX_RETAINED_LINES)
            .map(|index| format!("line-{index}"))
            .collect();
        studio.logs_ui.tails[0].seed(lines, String::new(), 0);
        assert_eq!(studio.logs_ui.tails[0].lines.len(), MAX_RETAINED_LINES);
        studio.logs_ui.filtered_cache = (0..MAX_RETAINED_LINES).collect();

        for follow in [true, false] {
            studio.logs_ui.follow = follow;
            let shown = visible_lines(&studio);
            assert_eq!(shown.len(), LOG_RENDER_CAP, "follow={follow}");
            assert_eq!(
                shown[0],
                format!("line-{}", MAX_RETAINED_LINES - LOG_RENDER_CAP)
            );
            assert_eq!(
                shown[LOG_RENDER_CAP - 1],
                format!("line-{}", MAX_RETAINED_LINES - 1)
            );
        }
        // Retained state is untouched by the render cap.
        assert_eq!(studio.logs_ui.tails[0].lines.len(), MAX_RETAINED_LINES);
        assert_eq!(studio.logs_ui.filtered_cache.len(), MAX_RETAINED_LINES);

        // Searching keeps the pager slice over the full filtered set.
        studio.logs_ui.query = String::from("line-1");
        let shown = visible_lines(&studio);
        let page_size = visible_page_size(studio.logs_ui.height_px);
        assert_eq!(shown.len(), page_size.min(MAX_RETAINED_LINES));
        assert_eq!(shown[0], "line-0");
        assert_eq!(shown[shown.len() - 1], format!("line-{}", shown.len() - 1));
    }

    #[test]
    fn tab_mapping_is_stable() {
        assert_eq!(LogTab::App.file_index(), None);
        assert_eq!(LogTab::Qemu.file_index(), Some(0));
        assert_eq!(LogTab::Serial.file_index(), Some(1));
        assert_eq!(LogTab::from_index(0), LogTab::App);
        assert_eq!(LogTab::from_index(1), LogTab::Qemu);
        assert_eq!(LogTab::from_index(2), LogTab::Serial);
        assert_eq!(LogTab::from_index(9), LogTab::App);
    }
}
