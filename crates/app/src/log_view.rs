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
    /// Monotonic identity of the retained lines, bumped on every mutation
    /// that can change them; the log filter cache keys on it.
    pub(crate) revision: u64,
    /// An oversize line is being skipped until its newline.
    skipping_oversize: bool,
    /// Trailing bytes of an incomplete UTF-8 sequence, carried to the next
    /// chunk so a multibyte character split across reads is not lost.
    pending_bytes: Vec<u8>,
}

/// Source of unique [`FileTail::revision`] values: a fresh number per
/// retained-lines mutation, so two different tails never compare equal by
/// revision alone.
static NEXT_TAIL_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_tail_revision() -> u64 {
    NEXT_TAIL_REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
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
        self.pending_bytes.clear();
        self.revision = next_tail_revision();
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
        // A read can end in the middle of a UTF-8 sequence: decode only the
        // complete prefix and carry at most three trailing bytes to the next
        // chunk, so a split multibyte character survives instead of turning
        // into a replacement character.
        let mut bytes = std::mem::take(&mut self.pending_bytes);
        bytes.extend_from_slice(chunk);
        let carry = incomplete_utf8_tail(&bytes);
        let split = bytes.len() - carry;
        self.pending_bytes = bytes[split..].to_vec();
        let text = String::from_utf8_lossy(&bytes[..split]);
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
        self.revision = next_tail_revision();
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
        let carry = incomplete_utf8_tail(bytes);
        let split = bytes.len() - carry;
        let text = String::from_utf8_lossy(&bytes[..split]);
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
        tail.pending_bytes = bytes[split..].to_vec();
        tail
    }
}

/// Length of the trailing bytes that form an incomplete UTF-8 sequence:
/// the bytes a chunk decoder must carry into the next chunk. A valid
/// sequence is at most four bytes, so at most three trailing bytes can be
/// pending; everything else decodes (lossily) now.
fn incomplete_utf8_tail(bytes: &[u8]) -> usize {
    for back in 1..=3.min(bytes.len()) {
        let byte = bytes[bytes.len() - back];
        if byte & 0xC0 == 0x80 {
            // Continuation byte: its lead is further back.
            continue;
        }
        let needed = match byte {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            // An invalid lead byte has no sequence to complete: let the
            // lossy decode replace it now instead of carrying it forever.
            _ => 1,
        };
        return if needed > back { back } else { 0 };
    }
    0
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

/// Logical App lines the view may show: everything, or only up to the
/// freeze point while paused.
pub(crate) fn app_view_len(studio: &crate::Studio) -> usize {
    studio
        .logs_ui
        .frozen_len
        .map_or_else(|| studio.logs.len(), |frozen| frozen.min(studio.logs.len()))
}

/// Cheap identity of everything [`recompute_log_filter`] reads: the tab,
/// the search/filter controls, the pause freeze point, the App buffer's
/// retained content and the file tails' retained lines. An unchanged key
/// means a refilter would rebuild exactly the same index list, so the
/// per-tick refresh can skip it.
#[derive(Debug, Clone)]
pub(crate) struct LogFilterKey {
    tab: LogTab,
    query: String,
    errors_only: bool,
    frozen_len: Option<usize>,
    app_view_len: usize,
    app_len: usize,
    app_bytes: usize,
    /// Newest App entry (text, repeats): a push either merges into it or
    /// appends a new one (evicting the head), so it plus length/bytes
    /// identifies the buffer.
    app_last: Option<(String, usize)>,
    tail_revisions: [u64; 2],
}

impl LogFilterKey {
    /// Whether `studio` still carries exactly the inputs this key was
    /// captured from.
    fn matches(&self, studio: &crate::Studio) -> bool {
        let ui = &studio.logs_ui;
        if let Some(frozen_len) = ui.frozen_len {
            // While paused the pane is a snapshot: the live buffer keeps
            // growing and evicting behind the freeze point, but none of it
            // can change what the frozen view shows, so only the controls
            // and the active file tail matter.
            return self.tab == ui.tab
                && self.query == ui.query
                && self.errors_only == ui.errors_only
                && self.frozen_len == Some(frozen_len)
                && self.tail_revisions == [ui.tails[0].revision, ui.tails[1].revision];
        }
        let last_matches = match (&self.app_last, studio.logs.entries().last()) {
            (None, None) => true,
            (Some((text, repeats)), Some((entry, entry_repeats))) => {
                text == entry && *repeats == entry_repeats
            }
            (Some(_), None) | (None, Some(_)) => false,
        };
        self.tab == ui.tab
            && self.query == ui.query
            && self.errors_only == ui.errors_only
            && self.frozen_len == ui.frozen_len
            && self.app_view_len == app_view_len(studio)
            && self.app_len == studio.logs.len()
            && self.app_bytes == studio.logs.bytes()
            && last_matches
            && self.tail_revisions == [ui.tails[0].revision, ui.tails[1].revision]
    }

    fn capture(studio: &crate::Studio) -> Self {
        let ui = &studio.logs_ui;
        Self {
            tab: ui.tab,
            query: ui.query.clone(),
            errors_only: ui.errors_only,
            frozen_len: ui.frozen_len,
            app_view_len: app_view_len(studio),
            app_len: studio.logs.len(),
            app_bytes: studio.logs.bytes(),
            app_last: studio
                .logs
                .entries()
                .last()
                .map(|(text, repeats)| (text.to_owned(), repeats)),
            tail_revisions: [ui.tails[0].revision, ui.tails[1].revision],
        }
    }
}

/// Rebuilds the filtered-index cache for the active tab when its inputs
/// changed. Runs in update handlers only — never in view — over logical
/// lines (App duplicates count once; their `(xN)` suffix is
/// display-only).
pub(crate) fn recompute_log_filter(studio: &mut crate::Studio) {
    if studio
        .logs_ui
        .filter_key
        .as_ref()
        .is_some_and(|key| key.matches(studio))
    {
        return;
    }
    let tab = studio.logs_ui.tab;
    let query = studio.logs_ui.query.clone();
    let errors_only = studio.logs_ui.errors_only;
    let indices = match tab.file_index() {
        Some(index) => filter_indices(
            studio.logs_ui.tails[index].lines.iter().map(String::as_str),
            &query,
            errors_only,
        ),
        None => {
            let end = app_view_len(studio);
            let texts: Vec<&str> = studio
                .logs
                .entries()
                .take(end)
                .map(|(text, _)| text)
                .collect();
            filter_indices(texts.into_iter(), &query, errors_only)
        }
    };
    studio.logs_ui.filtered_cache = indices;
    let key = LogFilterKey::capture(studio);
    studio.logs_ui.filter_key = Some(key);
    studio.logs_ui.filter_revision = studio.logs_ui.filter_revision.wrapping_add(1);
    #[cfg(test)]
    note_filter_recompute();
}

/// Lines the log pane renders for the active tab, from the handler-built
/// filtered cache: paged when a search query is active, otherwise the
/// last [`LOG_RENDER_CAP`] of the filtered set (see
/// [`log_render_range`]). The App tab prepends its vm-launch section
/// when that file has content. Shared by the view and Copy visible so
/// what is shown is exactly what copies; copy-all and search still
/// cover the whole retained set. Pure over `studio` state — no
/// filtering is recomputed here.
///
/// While paused this returns the frozen snapshot the pane shows (when the
/// filter controls still match it), so copying visible text copies the
/// frozen lines, not the buffer that kept growing behind them.
#[must_use]
pub(crate) fn visible_lines(studio: &crate::Studio) -> Vec<String> {
    if studio.logs_ui.frozen_len.is_some()
        && let Ok(cache) = studio.logs_ui.pane_cache.try_borrow()
        && let Some(frozen) = cache.frozen.as_ref()
        && frozen.matches_controls(studio)
    {
        return frozen.lines.clone();
    }
    live_visible_lines(studio)
}

/// [`visible_lines`] over the live buffer, ignoring any frozen snapshot.
fn live_visible_lines(studio: &crate::Studio) -> Vec<String> {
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

/// One rendered log-pane body: the empty-tab placeholder decision plus the
/// joined text widget content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LogPaneBody {
    /// [`visible_lines`] returned no lines: the view shows the empty-tab
    /// hint instead of the text widget.
    pub(crate) empty: bool,
    /// The lines joined with `\n`, exactly what the pane text widget
    /// renders.
    pub(crate) text: String,
}

/// Inputs of [`visible_lines`] that the filtered cache does not already
/// fold in: the filter generation, paging, pane geometry, the tab and the
/// locale-dependent launch header.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LogPaneKey {
    filter_revision: u64,
    match_page: usize,
    // Follow does not change visible_lines today (`log_render_range` is
    // follow-independent by design); it stays in the key so a future
    // follow-dependent render can never read a stale body.
    follow: bool,
    height_bits: u32,
    tab: LogTab,
    locale: crate::i18n::Locale,
    vm_launch_revision: u64,
}

impl LogPaneKey {
    fn capture(studio: &crate::Studio) -> Self {
        let ui = &studio.logs_ui;
        Self {
            filter_revision: ui.filter_revision,
            match_page: ui.match_page,
            follow: ui.follow,
            height_bits: ui.height_px.to_bits(),
            tab: ui.tab,
            locale: studio.locale.active,
            vm_launch_revision: ui.vm_launch_revision,
        }
    }
}

/// A paused pane: the body that was on screen when the freeze started,
/// tagged with the filter inputs it was rendered under. The live buffer
/// may grow and evict underneath; the snapshot keeps showing the same
/// lines until the controls change or the pause ends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FrozenPane {
    tab: LogTab,
    query: String,
    errors_only: bool,
    frozen_len: usize,
    /// Rendered lines, kept so `visible_lines` copies exactly the snapshot.
    lines: Vec<String>,
    body: LogPaneBody,
}

impl FrozenPane {
    /// Whether the current filter controls still describe this snapshot.
    fn matches_controls(&self, studio: &crate::Studio) -> bool {
        let ui = &studio.logs_ui;
        self.tab == ui.tab
            && self.query == ui.query
            && self.errors_only == ui.errors_only
            && ui.frozen_len == Some(self.frozen_len)
    }
}

/// The lines a [`LogPaneBody`] was joined from: the exact inverse of
/// `lines.join("\n")`, including empty lines (an empty body has none).
fn body_lines(body: &LogPaneBody) -> Vec<String> {
    if body.empty {
        return Vec::new();
    }
    body.text.split('\n').map(ToOwned::to_owned).collect()
}

/// Frame-to-frame cache of the joined log-pane text, stored in
/// [`crate::LogUiState`]: the view asks for the body every frame, the
/// rebuild happens only when a [`LogPaneKey`] input changes.
#[derive(Debug, Default)]
pub(crate) struct LogPaneCache {
    key: Option<LogPaneKey>,
    body: LogPaneBody,
    frozen: Option<FrozenPane>,
}

impl LogPaneCache {
    /// Drops the cached text (a hidden window releases it).
    pub(crate) fn clear(&mut self) {
        self.key = None;
        self.body = LogPaneBody::default();
        self.frozen = None;
    }
}

/// The pane body the view renders, rebuilt only when an input
/// [`visible_lines`] reads changed. The returned clone is one string copy;
/// the rebuild it avoids is 600 line clones plus a join.
#[must_use]
pub(crate) fn pane_body(studio: &crate::Studio) -> LogPaneBody {
    let key = LogPaneKey::capture(studio);
    let mut cache = studio.logs_ui.pane_cache.borrow_mut();
    if let Some(frozen_len) = studio.logs_ui.frozen_len {
        let ui = &studio.logs_ui;
        let inputs_match = cache.frozen.as_ref().is_some_and(|frozen| {
            frozen.tab == ui.tab
                && frozen.query == ui.query
                && frozen.errors_only == ui.errors_only
                && frozen.frozen_len == frozen_len
        });
        if !inputs_match {
            // On the pause itself the previous frame's body is exactly what
            // the user saw, so freeze that instead of re-deriving it from a
            // buffer that may already have evicted lines. A filter change
            // while paused rebuilds from the live buffer under the freeze
            // point.
            let (lines, body) = if cache.frozen.is_none() && cache.key.is_some() {
                let body = cache.body.clone();
                (body_lines(&body), body)
            } else {
                let lines = live_visible_lines(studio);
                let body = LogPaneBody {
                    empty: lines.is_empty(),
                    text: lines.join("\n"),
                };
                (lines, body)
            };
            cache.frozen = Some(FrozenPane {
                tab: ui.tab,
                query: ui.query.clone(),
                errors_only: ui.errors_only,
                frozen_len,
                lines,
                body,
            });
        }
        return cache
            .frozen
            .as_ref()
            .map(|frozen| frozen.body.clone())
            .unwrap_or_default();
    }
    cache.frozen = None;
    if cache.key.as_ref() != Some(&key) {
        let lines = visible_lines(studio);
        cache.body = LogPaneBody {
            empty: lines.is_empty(),
            text: lines.join("\n"),
        };
        cache.key = Some(key);
        #[cfg(test)]
        note_pane_rebuild();
    }
    cache.body.clone()
}

// Test-only counters: how often the gated work actually ran. Thread-local
// so concurrently running tests cannot see each other's calls.
#[cfg(test)]
thread_local! {
    static FILTER_RECOMPUTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PANE_REBUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_filter_recompute() {
    FILTER_RECOMPUTES.with(|count| count.set(count.get().saturating_add(1)));
}

#[cfg(test)]
pub(crate) fn filter_recompute_count() -> u64 {
    FILTER_RECOMPUTES.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_filter_recompute_count() {
    FILTER_RECOMPUTES.with(|count| count.set(0));
}

#[cfg(test)]
fn note_pane_rebuild() {
    PANE_REBUILDS.with(|count| count.set(count.get().saturating_add(1)));
}

#[cfg(test)]
pub(crate) fn pane_rebuild_count() -> u64 {
    PANE_REBUILDS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_pane_rebuild_count() {
    PANE_REBUILDS.with(|count| count.set(0));
}

#[cfg(test)]
mod tests;
