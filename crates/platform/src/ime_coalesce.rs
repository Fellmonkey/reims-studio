//! Pure `VK_PACKET` coalescer: groups a stream of Win32 UTF-16 code
//! units (one per synthesized `SendInput(KEYEVENTF_UNICODE)` keystroke)
//! into phrases before the app hands them to the guest agent.
//!
//! Port of Reims-Go `internal/host/ime_coalesce.go`'s decode/grouping
//! logic, without its transport: no timer lives here (the hook worker
//! owns the 40 ms flush timer and calls [`ImeCoalescer::flush`]), and
//! the target is a bare pid instead of a VM struct.

/// Maximum runes buffered before an immediate flush.
pub(crate) const MAX_COALESCE_RUNES: usize = 128;

/// Decodes `VK_PACKET` code units into phrases for one target pid.
///
/// Feed units with [`push`](Self::push) in arrival order; it returns
/// `Some((pid, text))` whenever a phrase completes (pid change, a
/// newline, or [`MAX_COALESCE_RUNES`] runes). Buffered leftovers are
/// handed out by [`flush`](Self::flush).
#[derive(Debug, Default)]
pub struct ImeCoalescer {
    /// High surrogate waiting for its low half; never flushed alone.
    pending_high: Option<u16>,
    /// Decoded runes of the phrase being built.
    buf: String,
    /// Rune count of `buf` (kept alongside so the cap is O(1) to check).
    runes: usize,
    /// Pid the buffered phrase belongs to; 0 = no phrase started.
    target_pid: u32,
}

impl ImeCoalescer {
    /// Creates an empty coalescer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes one UTF-16 code unit addressed to `pid`.
    ///
    /// Returns the completed `(pid, text)` phrase when this unit
    /// finished one: a pid change flushes the previous phrase first
    /// (the unit itself starts the new phrase), `'\r'` normalizes to
    /// `'\n'` and flushes including it, and the 128th rune flushes.
    /// `unit == 0` is ignored outright.
    pub fn push(&mut self, pid: u32, unit: u16) -> Option<(u32, String)> {
        if unit == 0 {
            return None;
        }
        // A pid change hands the buffered phrase back before this unit
        // starts the new one (mirrors the Go coalescer's target switch).
        let mut flushed = None;
        if self.target_pid != 0 && self.target_pid != pid {
            flushed = self.flush();
        }
        if self.target_pid == 0 {
            self.target_pid = pid;
        }

        // High surrogate: hold it until its low half arrives.
        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high = Some(unit);
            return flushed;
        }
        // Low surrogate: complete the pending pair, or drop as an orphan.
        if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(high) = self.pending_high.take() {
                let rune =
                    0x1_0000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                if let Some(character) = char::from_u32(rune) {
                    self.buf.push(character);
                    self.runes += 1;
                }
            }
            // One push returns at most one phrase: a pid-change flush
            // already produced wins, and this unit's completion waits
            // for the next push/flush instead of being dropped.
            if flushed.is_some() {
                return flushed;
            }
            if self.runes >= MAX_COALESCE_RUNES {
                return self.flush();
            }
            return None;
        }
        // BMP code unit: an orphaned high surrogate is discarded.
        self.pending_high = None;
        let character = if unit == u16::from(b'\r') {
            '\n'
        } else {
            // Every non-surrogate BMP value is a valid char.
            char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}')
        };
        self.buf.push(character);
        self.runes += 1;
        // One push returns at most one phrase: when the pid change
        // already flushed the previous phrase, this unit (even a
        // newline) stays buffered for the next push/flush so neither
        // phrase is lost.
        if flushed.is_some() {
            return flushed;
        }
        if character == '\n' || self.runes >= MAX_COALESCE_RUNES {
            return self.flush();
        }
        None
    }

    /// Hands out the buffered phrase, if any. A pending high surrogate
    /// is discarded (a flush never emits one alone), and repeated
    /// calls stay `None` until more units arrive.
    pub fn flush(&mut self) -> Option<(u32, String)> {
        self.pending_high = None;
        if self.buf.is_empty() || self.target_pid == 0 {
            self.buf.clear();
            self.runes = 0;
            self.target_pid = 0;
            return None;
        }
        let text = std::mem::take(&mut self.buf);
        self.runes = 0;
        let pid = self.target_pid;
        self.target_pid = 0;
        Some((pid, text))
    }
}

#[cfg(test)]
mod tests {
    use super::ImeCoalescer;

    /// Encodes a str the way `SendInput(KEYEVENTF_UNICODE)` delivers it:
    /// one UTF-16 code unit per `VK_PACKET` keystroke.
    fn units(text: &str) -> impl Iterator<Item = u16> + '_ {
        text.encode_utf16()
    }

    #[test]
    fn cjk_and_emoji_surrogates_coalesce_into_one_phrase() {
        // Go `TestIMECoalescerCJKAndEmojiSurrogates`, first leg: the
        // whole burst is one phrase, emoji surrogate pair included.
        let mut coalescer = ImeCoalescer::new();
        for unit in units("你好ABC🎉") {
            assert_eq!(coalescer.push(1001, unit), None, "no early flush");
        }
        assert_eq!(coalescer.flush(), Some((1001, String::from("你好ABC🎉"))));
    }

    #[test]
    fn pid_change_and_cr_flush_immediately() {
        // Go test, second leg: switching VM flushes "x" at once, then
        // '\r' normalizes to '\n' and flushes "y\n".
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.push(1001, u16::from(b'x')), None);
        assert_eq!(
            coalescer.push(1002, u16::from(b'y')),
            Some((1001, String::from("x")))
        );
        assert_eq!(
            coalescer.push(1002, u16::from(b'\r')),
            Some((1002, String::from("y\n")))
        );
        assert_eq!(coalescer.flush(), None);
    }

    #[test]
    fn pid_change_whose_unit_is_a_newline_keeps_both_phrases() {
        // One push returns one phrase: the pid-change flush wins and
        // the newline waits buffered instead of swallowing either.
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.push(1, u16::from(b'x')), None);
        assert_eq!(
            coalescer.push(2, u16::from(b'\r')),
            Some((1, String::from("x")))
        );
        assert_eq!(coalescer.flush(), Some((2, String::from("\n"))));
    }

    #[test]
    fn high_surrogate_waits_for_its_low_half() {
        let mut coalescer = ImeCoalescer::new();
        // 🎉 is U+1F389: high 0xD83C, low 0xDF89.
        assert_eq!(coalescer.push(7, 0xD83C), None);
        assert_eq!(coalescer.push(7, 0xDF89), None);
        assert_eq!(coalescer.flush(), Some((7, String::from("🎉"))));
    }

    #[test]
    fn orphan_high_surrogate_is_discarded_before_a_bmp_unit() {
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.push(7, 0xD83C), None);
        assert_eq!(coalescer.push(7, u16::from(b'a')), None);
        assert_eq!(coalescer.flush(), Some((7, String::from("a"))));
    }

    #[test]
    fn orphan_low_surrogate_is_dropped() {
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.push(7, 0xDF89), None);
        assert_eq!(coalescer.flush(), None);
    }

    #[test]
    fn flush_never_emits_a_lone_high_surrogate() {
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.push(7, u16::from(b'a')), None);
        assert_eq!(coalescer.push(7, 0xD83C), None);
        assert_eq!(coalescer.flush(), Some((7, String::from("a"))));
        // Idempotent: a second flush hands out nothing.
        assert_eq!(coalescer.flush(), None);
    }

    #[test]
    fn the_128th_rune_flushes_and_the_129th_starts_a_new_phrase() {
        let mut coalescer = ImeCoalescer::new();
        let mut flushed = Vec::new();
        for _ in 0..129 {
            if let Some(phrase) = coalescer.push(9, u16::from(b'a')) {
                flushed.push(phrase);
            }
        }
        assert_eq!(flushed.len(), 1, "exactly one flush at rune 128");
        assert_eq!(flushed[0].0, 9);
        assert_eq!(flushed[0].1.chars().count(), 128);
        assert_eq!(coalescer.flush(), Some((9, String::from("a"))));
    }

    #[test]
    fn zero_units_are_ignored() {
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.push(7, 0), None);
        assert_eq!(coalescer.push(7, u16::from(b'a')), None);
        assert_eq!(coalescer.push(7, 0), None);
        assert_eq!(coalescer.flush(), Some((7, String::from("a"))));
    }

    #[test]
    fn empty_flush_is_none_and_idempotent() {
        let mut coalescer = ImeCoalescer::new();
        assert_eq!(coalescer.flush(), None);
        assert_eq!(coalescer.flush(), None);
        assert_eq!(
            coalescer.push(3, u16::from(b'\n')),
            Some((3, String::from("\n")))
        );
        assert_eq!(coalescer.flush(), None);
    }
}
