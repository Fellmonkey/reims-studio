//! NUL-terminated UTF-16 decoding shared by the host probes.
//!
//! Windows APIs hand back wide-character buffers of many shapes
//! (registry hardware ids, monitor device names, volume labels, TAP
//! driver details). They all mean "UTF-16 up to the first NUL", so the
//! one spelling lives here instead of per module; callers keep their
//! own casing and trimming policy.

/// Decodes a UTF-16 slice up to its first NUL unit (or the whole slice
/// when unterminated), lossily: unpaired surrogates become U+FFFD
/// instead of an error.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "the current adopters (mounts, monitors, TAP creation) are Windows-only or test code; this is the shared spelling for future probes"
    )
)]
#[must_use]
pub(crate) fn utf16z_lossy(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

#[cfg(test)]
mod tests {
    use super::utf16z_lossy;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn decodes_terminated_unterminated_and_empty_slices() {
        assert_eq!(utf16z_lossy(&[]), "");
        assert_eq!(utf16z_lossy(&[0]), "");
        assert_eq!(utf16z_lossy(&[0x41, 0x42, 0]), "AB");
        assert_eq!(
            utf16z_lossy(&[0x41, 0x42]),
            "AB",
            "an unterminated buffer reads to its end (the bounded tail case)"
        );
    }

    #[test]
    fn stops_at_the_first_nul() {
        assert_eq!(utf16z_lossy(&[0x41, 0, 0x42]), "A");
        assert_eq!(utf16z_lossy(&[0, 0x41]), "");
    }

    #[test]
    fn decodes_pairs_and_replaces_unpaired_surrogates() {
        let text = "táp 你好 🎉";
        assert_eq!(utf16z_lossy(&wide(text)), text);
        // A lone high surrogate followed by a unit is replaced, not an
        // error; the following unit still decodes.
        assert_eq!(utf16z_lossy(&[0xD83C, 0x41]), "\u{FFFD}A");
        // A lone low surrogate is replaced.
        assert_eq!(utf16z_lossy(&[0xDF89, 0]), "\u{FFFD}");
        // A trailing lone high surrogate before NUL is replaced.
        assert_eq!(utf16z_lossy(&[0x41, 0xD83C, 0]), "A\u{FFFD}");
    }
}
