//! Log ring buffer and file rotation for the diagnostics panel.
//!
//! # Quick start
//!
//! ```
//! use reims_core::log::LogBuffer;
//!
//! let mut buffer = LogBuffer::new(128);
//! buffer.push("stamp wait");
//! buffer.push("stamp wait");
//! assert_eq!(buffer.page(0, 8), "stamp wait (x2)");
//! ```

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Default number of retained logical lines.
pub const DEFAULT_CAPACITY: usize = 256;
/// Default byte budget for all retained line text.
pub const DEFAULT_MAX_BYTES: usize = 1024 * 1024;
/// Maximum size of one log file before rotation.
pub const MAX_LOG_BYTES: u64 = 25 * 1024 * 1024;
/// Number of rotated files to keep.
pub const KEEP_ROTATED: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
struct LogEntry {
    text: String,
    repeats: usize,
    /// Whether `text` is a truncated prefix of the pushed line. Equality of
    /// prefixes does not mean equality of lines, so a truncated entry never
    /// merges with anything.
    truncated: bool,
}

/// A bounded ring buffer that collapses consecutive duplicate lines.
///
/// Bounded twice: by the number of logical lines and by the total bytes of
/// retained text ([`DEFAULT_MAX_BYTES`] unless set with
/// [`LogBuffer::with_max_bytes`]), so a chatty producer cannot grow the
/// process without limit. An oversized single line is truncated on a UTF-8
/// boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogBuffer {
    entries: std::collections::VecDeque<LogEntry>,
    capacity: usize,
    max_bytes: usize,
    bytes: usize,
}

impl LogBuffer {
    /// Creates an empty buffer that keeps at most `capacity` logical lines
    /// and [`DEFAULT_MAX_BYTES`] bytes of text.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: std::collections::VecDeque::new(),
            capacity: capacity.max(1),
            max_bytes: DEFAULT_MAX_BYTES,
            bytes: 0,
        }
    }

    /// Sets the byte budget for retained line text (at least one byte, and
    /// always enough for the newest line).
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes.max(1);
        self.trim();
        self
    }

    /// Appends a line, merging it into the previous entry when identical.
    ///
    /// The comparison happens on the borrow before any allocation, so a
    /// repeated line costs a string compare instead of a fresh `String`;
    /// an owned line that is kept moves into the buffer instead of being
    /// copied again.
    pub fn push<'a>(&mut self, line: impl Into<Cow<'a, str>>) {
        let line = line.into();
        let truncated = line.len() > self.max_bytes;
        let mut end = line.len();
        if truncated {
            end = self.max_bytes;
            // Walking back to a char boundary must strictly converge:
            // offset 0 is always a boundary, so each step only shrinks.
            while !line.is_char_boundary(end) {
                let previous = end;
                end -= 1;
                assert!(end < previous, "truncation must shrink the end offset");
            }
        }
        // Only a whole line may merge: two distinct long lines can share
        // their truncated prefix (and a short line can equal one), and
        // collapsing them would report one line with an inflated repeat
        // count instead of both.
        if !truncated
            && let Some(last) = self.entries.back_mut()
            && !last.truncated
            && last.text == line[..end]
        {
            last.repeats += 1;
            return;
        }
        if self.entries.len() == self.capacity {
            self.pop_front();
        }
        self.bytes += end;
        let text = if truncated {
            line[..end].to_owned()
        } else {
            line.into_owned()
        };
        self.entries.push_back(LogEntry {
            text,
            repeats: 1,
            truncated,
        });
        self.trim();
    }

    fn pop_front(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.bytes -= entry.text.len();
        }
    }

    /// Evicts the oldest lines until the byte budget holds; the newest line
    /// always stays.
    fn trim(&mut self) {
        while self.bytes > self.max_bytes && self.entries.len() > 1 {
            let before = self.entries.len();
            self.pop_front();
            // The loop condition can only stop holding when each pass
            // evicts one entry (the buffer is non-empty here).
            assert!(
                self.entries.len() < before,
                "trimming must evict exactly one entry per iteration"
            );
        }
    }

    /// Returns the number of bytes of retained line text.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Returns the number of logical lines in the buffer.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true when the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// One logical line: its text and how many times it repeated.
    pub fn entries(&self) -> impl Iterator<Item = (&str, usize)> {
        self.entries
            .iter()
            .map(|entry| (entry.text.as_str(), entry.repeats))
    }

    /// Renders `count` lines starting at `start` as one text block.
    ///
    /// The returned string is intended for a single `iced::widget::text`
    /// without `scrollable` or clipping. Duplicates are rendered as
    /// `<line> (xN)`.
    pub fn page(&self, start: usize, count: usize) -> String {
        use std::fmt::Write as _;

        let entries = || self.entries.iter().skip(start).take(count);
        // One allocation for the whole page: text, separators and suffixes
        // are written in place (the suffix reservation is an upper estimate,
        // an undersized page just grows the string).
        let mut page = String::with_capacity(
            entries()
                .map(|entry| entry.text.len() + 1 + if entry.repeats == 1 { 0 } else { 8 })
                .sum(),
        );
        for (index, entry) in entries().enumerate() {
            if index > 0 {
                page.push('\n');
            }
            page.push_str(&entry.text);
            if entry.repeats != 1 {
                // Writing into a String is infallible.
                let _ = write!(page, " (x{})", entry.repeats);
            }
        }
        page
    }

    /// Removes all buffered lines.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

/// Failures while rotating a log file.
#[derive(Debug, Error)]
pub enum LogError {
    /// A file operation failed.
    #[error("log rotation failed for {0}")]
    Io(#[from] crate::error::IoError),
    /// `keep` was zero.
    #[error("log rotation must keep at least one file")]
    NoRetention,
}

fn numbered(path: &Path, index: usize) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

fn rotate_error(path: &Path, source: std::io::Error) -> LogError {
    LogError::Io(crate::error::IoError::new(path, source))
}

/// Removes `path` if it exists; a file that vanished concurrently is
/// already gone, which is the outcome the caller wanted.
fn remove_if_present(path: &Path) -> Result<(), LogError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(rotate_error(path, source)),
    }
}

/// Renames `from` to `to`, treating a source that vanished concurrently
/// as nothing to shift. Checking `exists()` first would still race the
/// rename; matching the rename's own `NotFound` is the atomic answer.
fn rename_if_present(from: &Path, to: &Path) -> Result<bool, LogError> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(source) => Err(rotate_error(from, source)),
    }
}

/// Rotates `path` when it reached `max_bytes`, retaining `keep` old files.
///
/// Rotation renames `path` to `path.1`, `path.1` to `path.2`, and so on. The
/// oldest file is dropped. A missing file is not an error.
///
/// # Errors
///
/// Returns [`LogError::NoRetention`] when `keep` is zero, or [`LogError::Io`]
/// on a filesystem failure.
pub fn rotate_if_needed(path: &Path, max_bytes: u64, keep: usize) -> Result<bool, LogError> {
    if keep == 0 {
        return Err(LogError::NoRetention);
    }
    let size = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(rotate_error(path, source)),
    };
    if size < max_bytes {
        return Ok(false);
    }

    // Drop the oldest retained file before shifting, so no file outside
    // `1..=keep` is ever created. Every step tolerates the file being
    // removed concurrently: `exists()` then `rename` would still race.
    let oldest = numbered(path, keep);
    remove_if_present(&oldest)?;
    for index in (1..keep).rev() {
        let source_path = numbered(path, index);
        let target_path = numbered(path, index + 1);
        rename_if_present(&source_path, &target_path)?;
    }
    if !rename_if_present(path, &numbered(path, 1))? {
        // The log vanished between the size check and the rename: there is
        // nothing left to rotate, and recreating it would be a lie.
        return Ok(false);
    }
    File::create(path).map_err(|source| rotate_error(path, source))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use crate::log::LogError;
    use crate::log::numbered;
    use crate::log::remove_if_present;
    use crate::log::rename_if_present;
    use crate::log::rotate_if_needed;
    use crate::log::{DEFAULT_MAX_BYTES, MAX_LOG_BYTES};
    use crate::prelude::LogBuffer;
    use std::fs::File;
    use std::io::Write as _;

    #[test]
    fn duplicates_collapse_into_a_counter() {
        let mut buffer = LogBuffer::new(4);
        for _ in 0..3 {
            buffer.push("stamp wait");
        }
        buffer.push("reims-vgpu: fatal: VK_DEVICE_LOST");
        assert_eq!(buffer.len(), 2);
        assert_eq!(
            buffer.page(0, 10),
            "stamp wait (x3)\nreims-vgpu: fatal: VK_DEVICE_LOST"
        );
    }

    #[test]
    fn capacity_evicts_the_oldest_logical_line() {
        let mut buffer = LogBuffer::new(2);
        buffer.push("one");
        buffer.push("two");
        buffer.push("three");
        assert_eq!(buffer.page(0, 10), "two\nthree");
    }

    #[test]
    fn page_slices_from_an_offset() {
        let mut buffer = LogBuffer::new(8);
        buffer.push("one");
        buffer.push("two");
        buffer.push("three");
        assert_eq!(buffer.page(1, 1), "two");
    }

    #[test]
    fn clear_and_empty() {
        let mut buffer = LogBuffer::new(4);
        assert!(buffer.is_empty());
        assert_eq!(buffer.len(), 0);
        assert_eq!(buffer.page(0, 4), "");

        buffer.push("one");
        buffer.push("two");
        assert!(!buffer.is_empty());
        assert_eq!(buffer.len(), 2);

        buffer.clear();
        assert!(buffer.is_empty());
        assert_eq!(buffer.len(), 0);
        assert_eq!(buffer.page(0, 4), "");

        buffer.push("three");
        assert_eq!(buffer.page(0, 4), "three");
    }

    #[test]
    fn entries_exposes_text_and_repeats_without_changing_page() {
        let mut buffer = LogBuffer::new(4);
        buffer.push("one");
        buffer.push("one");
        buffer.push("two");
        let entries: Vec<(&str, usize)> = buffer.entries().collect();
        assert_eq!(entries, vec![("one", 2), ("two", 1)]);
        assert_eq!(buffer.page(0, 10), "one (x2)\ntwo");
    }

    #[test]
    fn byte_budget_evicts_the_oldest_entries() {
        let mut buffer = LogBuffer::new(8).with_max_bytes(10);
        buffer.push("0123456789");
        assert_eq!(buffer.bytes(), 10);
        buffer.push("abc");
        assert_eq!(buffer.page(0, 10), "abc");
        assert_eq!(buffer.bytes(), 3);
    }

    #[test]
    fn default_byte_budgets_match_their_spellings() {
        assert_eq!(DEFAULT_MAX_BYTES, 1024 * 1024);
        assert_eq!(MAX_LOG_BYTES, 25 * 1024 * 1024);
    }

    #[test]
    fn byte_budget_keeps_lines_that_exactly_fill_it() {
        let mut buffer = LogBuffer::new(8).with_max_bytes(10);
        buffer.push("abcde");
        buffer.push("fghij");
        assert_eq!(buffer.bytes(), 10);
        assert_eq!(buffer.page(0, 10), "abcde\nfghij");
    }

    #[test]
    fn shrinking_the_byte_budget_never_evicts_the_newest_line() {
        let mut buffer = LogBuffer::new(8);
        buffer.push("0123456789");
        let buffer = buffer.with_max_bytes(5);
        assert_eq!(buffer.len(), 1);
        assert_eq!(buffer.page(0, 4), "0123456789");
        assert_eq!(buffer.bytes(), 10);
    }

    #[test]
    fn oversized_line_is_truncated_on_a_char_boundary() {
        let mut buffer = LogBuffer::new(4).with_max_bytes(5);
        buffer.push("привет");
        assert_eq!(buffer.page(0, 4), "пр");
        assert_eq!(buffer.bytes(), 4);
    }

    #[test]
    fn duplicates_do_not_grow_the_byte_budget() {
        let mut buffer = LogBuffer::new(4);
        buffer.push("same");
        buffer.push("same");
        buffer.push("same");
        assert_eq!(buffer.bytes(), 4);
        assert_eq!(buffer.page(0, 4), "same (x3)");
    }

    #[test]
    fn truncated_lines_never_merge_with_their_prefix() {
        // Two distinct long lines share their first five bytes; the byte
        // budget keeps one truncated entry, and it must not report a
        // repeat it never proved.
        let mut buffer = LogBuffer::new(8).with_max_bytes(5);
        buffer.push("abcde-one");
        buffer.push("abcde-two");
        assert_eq!(buffer.page(0, 10), "abcde");

        // A short line equal to a truncated entry's text is still a new
        // line: a merge would show (x2).
        let mut buffer = LogBuffer::new(8).with_max_bytes(5);
        buffer.push("abcde-long");
        buffer.push("abcde");
        assert_eq!(buffer.page(0, 10), "abcde");

        // Repeating an oversized line cannot prove equality either.
        let mut buffer = LogBuffer::new(8).with_max_bytes(5);
        buffer.push("abcde-one");
        buffer.push("abcde-one");
        assert_eq!(buffer.page(0, 10), "abcde");
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn rotation_treats_a_vanished_numbered_file_as_nothing_to_shift() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("session.log.1");
        let target = dir.path().join("session.log.2");
        assert!(
            !rename_if_present(&missing, &target).expect("a missing source is not an error"),
            "nothing was shifted"
        );
        assert!(!target.exists());
        // Oldest-file removal is equally idempotent.
        remove_if_present(&missing).expect("removing a missing file is not an error");
        std::fs::write(&missing, b"x").expect("write rotated file");
        remove_if_present(&missing).expect("removing an existing file works");
        assert!(!missing.exists());
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn rotation_preserves_content_and_drops_oldest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("session.log");
        for content in [b"one".as_slice(), b"two".as_slice(), b"three".as_slice()] {
            std::fs::write(&log, content).expect("write log");
            assert!(rotate_if_needed(&log, 1, 2).expect("rotate"));
        }
        assert_eq!(
            std::fs::read(numbered(&log, 1)).expect("newest rotated file"),
            b"three"
        );
        assert_eq!(
            std::fs::read(numbered(&log, 2)).expect("older rotated file"),
            b"two"
        );
        assert!(!numbered(&log, 3).exists());
        assert_eq!(std::fs::read(&log).expect("current log"), b"");
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn rotation_keeps_the_configured_number_of_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("session.log");
        for _ in 0..3 {
            let mut file = File::create(&log).expect("create log");
            file.write_all(b"0123456789").expect("write log");
            assert!(rotate_if_needed(&log, 10, 2).expect("rotate"));
        }
        assert!(log.exists());
        assert!(numbered(&log, 1).exists());
        assert!(numbered(&log, 2).exists());
        assert!(!numbered(&log, 3).exists());
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn rotation_ignores_small_and_missing_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("missing.log");
        assert!(!rotate_if_needed(&log, 10, 1).expect("missing file"));
        let mut file = File::create(&log).expect("create log");
        file.write_all(b"short").expect("write log");
        drop(file);
        assert!(!rotate_if_needed(&log, 10, 1).expect("small file"));
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn rotation_requires_retention() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("session.log");
        assert!(matches!(
            rotate_if_needed(&log, 10, 0),
            Err(LogError::NoRetention)
        ));
    }
}
