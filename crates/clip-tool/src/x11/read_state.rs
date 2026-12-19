//! Pure read-side accumulation: the state machine behind the X11
//! `GetProperty` loop in `read`, with no X11 connection in sight.
//!
//! One [`Chunk`] per server reply feeds [`SelectionAccumulator`],
//! which enforces the documented limits (no `INCR`, 64 MiB total,
//! forward progress, offset arithmetic) and gathers either payload
//! bytes or `TARGETS` atom values. The module is compiled for tests on
//! every platform so these untrusted-owner rules are table-tested
//! without a server; the x11rb glue stays in `read`.

/// Read-side accumulation cap: a selection payload (or `TARGETS`
/// reply) larger than 64 MiB is refused instead of being buffered
/// unbounded in memory.
pub(super) const MAX_SELECTION_BYTES: usize = 64 * 1024 * 1024;

/// Formats an X11 error the way every clip-tool error message does
/// (the `Debug` spelling, which carries the protocol error name and
/// code). Pure so it is tested on every host; the connection helpers in
/// `conn` share it.
pub(super) fn err_str<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

/// One `GetProperty` reply as the accumulator sees it.
pub(super) struct Chunk<'a> {
    /// Whether the reply's type is the `INCR` atom.
    pub type_is_incr: bool,
    /// The reply's format in bits (8, 16 or 32).
    pub format: u8,
    /// The raw value bytes of this chunk.
    pub value: &'a [u8],
    /// Bytes remaining after this chunk (`0` = the transfer is done).
    pub bytes_after: u32,
}

/// What a completed property transfer gathered.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SelectionPayload {
    /// Payload bytes for a `Read`.
    Bytes(Vec<u8>),
    /// Atom values for a `TARGETS` listing.
    Targets(Vec<u32>),
}

/// Incremental state of one selection/property transfer.
///
/// The limits are the crate's documented ones: an `INCR` reply is
/// refused cleanly (chunked transfers are not implemented), the total
/// raw bytes may not exceed [`MAX_SELECTION_BYTES`], a non-final empty
/// chunk is a no-progress error, and the 4-byte-unit offset can never
/// wrap.
#[derive(Debug)]
pub(super) struct SelectionAccumulator {
    /// Whether this transfer lists `TARGETS` (atom values) instead of
    /// gathering payload bytes.
    list_targets: bool,
    /// Gathered payload bytes (`Read` only).
    data: Vec<u8>,
    /// Gathered atom values (`TARGETS` only).
    atoms: Vec<u32>,
    /// Next `GetProperty` offset, in 4-byte units.
    offset: u32,
    /// Raw value bytes gathered across chunks (payload or atom words).
    accumulated: usize,
}

impl SelectionAccumulator {
    /// A fresh accumulator for one property transfer.
    pub(super) fn new(list_targets: bool) -> Self {
        Self {
            list_targets,
            data: Vec::new(),
            atoms: Vec::new(),
            offset: 0,
            accumulated: 0,
        }
    }

    /// The offset (4-byte units) the next `GetProperty` chunk starts
    /// at.
    pub(super) fn offset(&self) -> u32 {
        self.offset
    }

    /// Feeds one reply chunk: `Ok(true)` asks for the next chunk at
    /// [`Self::offset`], `Ok(false)` means the transfer is complete
    /// and [`Self::finish`] has the payload.
    ///
    /// # Errors
    ///
    /// Returns the user-facing reason when the owner replied with
    /// `INCR`, the payload passed the 64 MiB cap, a `TARGETS` reply
    /// was not format 32, the property stopped making progress, or
    /// the offset overflowed.
    pub(super) fn push(&mut self, chunk: Chunk<'_>) -> Result<bool, String> {
        if chunk.type_is_incr {
            return Err("selection owner replied with INCR, which reims-clip-tool does not read (payload too large for a plain property transfer)".to_string());
        }
        self.accumulated = self
            .accumulated
            .checked_add(chunk.value.len())
            .ok_or_else(|| "selection payload exceeds 64 MiB cap".to_string())?;
        if self.accumulated > MAX_SELECTION_BYTES {
            return Err("selection payload exceeds 64 MiB cap".to_string());
        }
        if self.list_targets {
            if chunk.format != 32 {
                return Err(format!(
                    "TARGETS reply has unexpected format {} (want 32)",
                    chunk.format
                ));
            }
            // Same shape as x11rb's `GetPropertyReply::value32`:
            // native-endian 4-byte words, a trailing remainder ignored.
            self.atoms.extend(
                chunk
                    .value
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| u32::from_ne_bytes(*word)),
            );
        } else {
            // One reservation for the whole remaining transfer instead
            // of Vec's amortized doubling: `bytes_after` says how much
            // is still coming, so the reply is reserved up front (never
            // beyond the cap already enforced above) and later chunks
            // append without reallocating and recopying.
            let predicted = self
                .accumulated
                .saturating_add(usize::try_from(chunk.bytes_after).unwrap_or(usize::MAX))
                .min(MAX_SELECTION_BYTES);
            if predicted > self.data.len() {
                self.data.reserve(predicted - self.data.len());
            }
            self.data.extend_from_slice(chunk.value);
        }
        if chunk.bytes_after == 0 {
            return Ok(false);
        }
        if chunk.value.is_empty() {
            return Err("selection property stopped making progress".to_string());
        }
        let advance = u32::try_from(chunk.value.len().div_ceil(4)).unwrap_or(u32::MAX);
        self.offset = self
            .offset
            .checked_add(advance)
            .ok_or_else(|| "selection property offset overflow".to_string())?;
        Ok(true)
    }

    /// The gathered payload of a completed transfer.
    pub(super) fn finish(self) -> SelectionPayload {
        if self.list_targets {
            SelectionPayload::Targets(self.atoms)
        } else {
            SelectionPayload::Bytes(self.data)
        }
    }
}

/// Renders a `TARGETS` listing: one name per line, atoms the server
/// cannot name skipped (the read path's best-effort `atom_name`).
///
/// `names` is parallel to `atoms` (one entry per atom, `None` when the
/// server could not name it). They are zipped, so the pairing is
/// positional and explicit: a short `names` slice can only drop trailing
/// atoms, never shift a name onto another atom.
pub(super) fn format_targets(atoms: &[u32], names: &[Option<String>]) -> String {
    let mut text = String::new();
    for (_, name) in atoms.iter().zip(names) {
        if let Some(name) = name {
            text.push_str(name);
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{
        Chunk, MAX_SELECTION_BYTES, SelectionAccumulator, SelectionPayload, err_str, format_targets,
    };

    fn chunk(value: &[u8], bytes_after: u32) -> Chunk<'_> {
        Chunk {
            type_is_incr: false,
            format: 8,
            value,
            bytes_after,
        }
    }

    fn targets_chunk(value: &[u8], format: u8, bytes_after: u32) -> Chunk<'_> {
        Chunk {
            type_is_incr: false,
            format,
            value,
            bytes_after,
        }
    }

    #[test]
    fn incr_reply_is_refused_cleanly() {
        let mut accumulator = SelectionAccumulator::new(false);
        let error = accumulator
            .push(Chunk {
                type_is_incr: true,
                format: 8,
                value: b"x",
                bytes_after: 0,
            })
            .expect_err("INCR must be refused");
        assert!(error.contains("INCR"), "{error}");
    }

    #[test]
    fn payload_at_the_cap_is_gathered() {
        // Exactly the cap is accepted (the last chunk), and the payload
        // is complete.
        let at_cap = vec![0u8; MAX_SELECTION_BYTES];
        let mut accumulator = SelectionAccumulator::new(false);
        assert_eq!(accumulator.push(chunk(&at_cap, 0)), Ok(false));
        assert_eq!(
            accumulator.finish(),
            SelectionPayload::Bytes(at_cap),
            "the cap itself is not over the cap"
        );
    }

    #[test]
    fn payload_over_the_cap_is_refused() {
        // One byte more is refused before the bytes are buffered.
        let over_cap = vec![0u8; MAX_SELECTION_BYTES + 1];
        let mut accumulator = SelectionAccumulator::new(false);
        let error = accumulator
            .push(chunk(&over_cap, 0))
            .expect_err("over the cap must be refused");
        assert_eq!(error, "selection payload exceeds 64 MiB cap");
    }

    #[test]
    fn empty_non_final_chunk_is_a_no_progress_error() {
        let mut accumulator = SelectionAccumulator::new(false);
        let error = accumulator
            .push(chunk(b"", 1))
            .expect_err("empty with more to come must fail");
        assert_eq!(error, "selection property stopped making progress");
        // An empty FINAL chunk is a legitimate empty selection.
        let mut accumulator = SelectionAccumulator::new(false);
        assert_eq!(accumulator.push(chunk(b"", 0)), Ok(false));
        assert_eq!(accumulator.finish(), SelectionPayload::Bytes(Vec::new()));
    }

    #[test]
    fn targets_reply_must_be_format_32() {
        let mut accumulator = SelectionAccumulator::new(true);
        let error = accumulator
            .push(targets_chunk(&[1, 0, 0, 0], 8, 0))
            .expect_err("format 8 TARGETS must be refused");
        assert_eq!(error, "TARGETS reply has unexpected format 8 (want 32)");
    }

    #[test]
    fn targets_atoms_accumulate_across_chunks_native_endian() {
        let first = 7u32.to_ne_bytes();
        let second = [9u32.to_ne_bytes(), 11u32.to_ne_bytes()].concat();
        let mut accumulator = SelectionAccumulator::new(true);
        assert_eq!(accumulator.push(targets_chunk(&first, 32, 4)), Ok(true));
        assert_eq!(accumulator.offset(), 1);
        assert_eq!(accumulator.push(targets_chunk(&second, 32, 0)), Ok(false));
        assert_eq!(
            accumulator.finish(),
            SelectionPayload::Targets(vec![7, 9, 11])
        );
    }

    #[test]
    fn offset_advances_by_whole_4_byte_units() {
        // 5 value bytes occupy two 4-byte units.
        let mut accumulator = SelectionAccumulator::new(false);
        assert_eq!(accumulator.push(chunk(b"abcde", 1)), Ok(true));
        assert_eq!(accumulator.offset(), 2);
        assert_eq!(accumulator.push(chunk(b"f", 0)), Ok(false));
        assert_eq!(
            accumulator.finish(),
            SelectionPayload::Bytes(b"abcdef".to_vec())
        );
    }

    #[test]
    fn offset_overflow_is_refused() {
        let mut accumulator = SelectionAccumulator::new(false);
        accumulator.offset = u32::MAX - 1;
        let error = accumulator
            .push(chunk(b"abcdefgh", 1))
            .expect_err("offset overflow must be refused");
        assert_eq!(error, "selection property offset overflow");
    }

    #[test]
    fn multi_chunk_payload_is_concatenated_in_order() {
        let mut accumulator = SelectionAccumulator::new(false);
        assert_eq!(accumulator.push(chunk(b"hello ", 5)), Ok(true));
        assert_eq!(accumulator.push(chunk(b"world", 0)), Ok(false));
        assert_eq!(
            accumulator.finish(),
            SelectionPayload::Bytes(b"hello world".to_vec())
        );
    }

    #[test]
    fn reserving_the_remaining_transfer_avoids_reallocation() {
        const CHUNK: usize = 4 * 1024 * 1024;
        const TOTAL: usize = 64 * 1024 * 1024;
        let block = vec![0x5a_u8; CHUNK];

        // Before: Vec::new + extend_from_slice per chunk (amortized
        // doubling reallocates and recopies the gathered bytes).
        let started = std::time::Instant::now();
        let mut old_data = Vec::new();
        let mut old_growths = 0usize;
        let mut old_recopied = 0usize;
        let mut fed = 0usize;
        while fed < TOTAL {
            let this = CHUNK.min(TOTAL - fed);
            let capacity = old_data.capacity();
            old_data.extend_from_slice(&block[..this]);
            if old_data.capacity() != capacity {
                old_growths += 1;
                // A reallocating growth copies the old contents.
                old_recopied += fed;
            }
            fed += this;
        }
        let old_elapsed = started.elapsed();

        // After: SelectionAccumulator::push reserves the predicted
        // remainder (`value + bytes_after`, capped) once.
        let started = std::time::Instant::now();
        let mut accumulator = SelectionAccumulator::new(false);
        let mut new_growths = 0usize;
        let mut new_recopied = 0usize;
        let mut capacity = accumulator.data.capacity();
        let mut fed = 0usize;
        while fed < TOTAL {
            let this = CHUNK.min(TOTAL - fed);
            let bytes_after = u32::try_from(TOTAL - fed - this).expect("64 MiB fits u32");
            assert_eq!(
                accumulator.push(chunk(&block[..this], bytes_after)),
                Ok(fed + this < TOTAL)
            );
            if accumulator.data.capacity() != capacity {
                new_growths += 1;
                new_recopied += fed;
                capacity = accumulator.data.capacity();
            }
            fed += this;
        }
        let new_elapsed = started.elapsed();
        let SelectionPayload::Bytes(data) = accumulator.finish() else {
            panic!("payload accumulation must finish as bytes");
        };
        assert_eq!(data.len(), TOTAL);

        println!(
            "64 MiB in {CHUNK}-byte chunks: before {old_growths} reallocations recopying \
             {old_recopied} bytes ({old_elapsed:?}); after {new_growths} reallocation recopying \
             {new_recopied} bytes ({new_elapsed:?})"
        );
        assert_eq!(new_growths, 1, "one reservation covers the whole transfer");
        assert_eq!(new_recopied, 0);
    }

    #[test]
    fn format_targets_skips_atoms_without_a_name() {
        let atoms = [1u32, 2, 3];
        let names = [
            Some("UTF8_STRING".to_string()),
            None,
            Some("TARGETS".to_string()),
        ];
        let text = format_targets(&atoms, &names);
        assert_eq!(text, "UTF8_STRING\nTARGETS\n");
        // Names pair positionally with atoms: a short slice drops
        // trailing atoms instead of shifting a name onto another atom.
        assert_eq!(format_targets(&atoms, &names[..1]), "UTF8_STRING\n");
    }

    #[test]
    fn err_str_uses_the_debug_spelling() {
        assert_eq!(err_str("boom"), "\"boom\"");
        assert_eq!(err_str(42u8), "42");
    }
}
