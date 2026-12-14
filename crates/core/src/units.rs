//! Shared formatting primitives: binary byte sizes, abbreviated month
//! names, the days-to-civil-date conversion behind date labels, and the
//! small byte helpers (lowercase hex, FNV-1a) several callers hash with.
//!
//! # Quick start
//!
//! ```
//! use reims_core::units::size;
//!
//! assert_eq!(size(512), "512 B");
//! assert_eq!(size(3 * 1024 * 1024), "3 MiB");
//! assert_eq!(size(3 * 1024 * 1024 * 1024 / 2), "1.5 GiB");
//! ```

/// Abbreviated English month names, January first.
pub const MONTH_ABBR: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Longest usable AF_UNIX socket path on this host, in bytes: Windows
/// `sockaddr_un.sun_path` holds 108 bytes including the NUL terminator
/// (107 usable), while Unix `sun_path` is 108 bytes on Linux with the
/// QEMU/app layers keeping 4 bytes of headroom (103) — the app layer's
/// bound, shared here so every socket placement (QMP, packetbridge,
/// the bridge crate's own `check_socket_path`) agrees on one limit
/// instead of restating 107/103 per call site. The packetbridge Unix
/// backend historically allowed 107; it now uses this same 103 bound
/// so a path the app layer produces is never longer than the bridge
/// accepts, and vice versa.
#[cfg(windows)]
pub const MAX_UNIX_SOCKET_PATH: usize = 107;
/// See the Windows arm: the shared AF_UNIX path bound off Windows.
#[cfg(not(windows))]
pub const MAX_UNIX_SOCKET_PATH: usize = 103;

/// Days since 1970-01-01 to a proleptic Gregorian `(year, month, day)`
/// (Hinnant's algorithm). Callers own the time-of-day split.
pub fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    #[expect(
        clippy::cast_possible_wrap,
        reason = "yoe is doe/365 with doe < 146097 (rem_euclid), so yoe <= 400 fits i64"
    )]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Hinnant's doy is in 0..366, so this day of month is in 1..=31"
    )]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Hinnant's mp is in 0..=11, so the shifted month is in 1..=12"
    )]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// `(year, month, day)` to days since 1970-01-01 (Hinnant's inverse of
/// [`civil_from_days`]), for a valid proleptic Gregorian date
/// (`month` in 1..=12, `day` in 1..=31). The pair round-trips:
/// `days_from_civil(..civil_from_days(d)) == d`.
#[must_use]
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month_shifted = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * month_shifted + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Lowercase hexadecimal encoding of `bytes`, two digits per byte.
#[must_use]
pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

/// FNV-1a 64-bit hash of `bytes` (offset basis `0xcbf29ce484222325`, prime
/// `0x100000001b3`): the deterministic, unkeyed fingerprint the QEMU
/// socket naming and the Linux clipboard sequence already use, so every
/// caller hashes identically without a randomizing hasher.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    fnv1a_update(0xcbf2_9ce4_8422_2325, bytes)
}

/// One FNV-1a step sequence over `bytes`, continuing `state` (the Linux
/// clipboard fingerprint folds chunks incrementally, so it cannot use the
/// one-shot [`fnv1a`]).
#[must_use]
pub fn fnv1a_update(mut state: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        state = (state ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    state
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0u32;
    while index < 256 {
        let mut entry = index;
        let mut bit = 0;
        while bit < 8 {
            entry = if entry & 1 != 0 {
                0xEDB8_8320 ^ (entry >> 1)
            } else {
                entry >> 1
            };
            bit += 1;
        }
        table[index as usize] = entry;
        index += 1;
    }
    table
};

/// CRC-32 (IEEE, polynomial `0xEDB88320`) of `bytes`, table-driven: the
/// canonical checksum behind the diagnostics ZIP writer, GPT/HFS+
/// checksums and the gzip trailer, so every caller agrees byte-for-byte.
/// `crc32_ieee(b"123456789")` is `0xCBF4_3926`.
#[must_use]
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        let index = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = CRC32_TABLE[index] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Encodes `bytes` as standard-alphabet base64 with `=` padding: the
/// spelling the guest bridge's input drain (consumed by a shell
/// `base64 -d`) and the guest agent's share manifest both carry, so
/// every host-side caller emits byte-identical text. The guest agent
/// keeps its own mirror because it ships to the guest without a prod
/// `reims-core` dependency; this is the host-side canonical spelling.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        encoded.push(char::from(ALPHABET[(triple >> 18) as usize & 63]));
        encoded.push(char::from(ALPHABET[(triple >> 12) as usize & 63]));
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[(triple >> 6) as usize & 63])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[triple as usize & 63])
        } else {
            '='
        });
    }
    encoded
}

/// The six-bit value of one standard-alphabet base64 byte.
fn base64_value(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes standard-alphabet base64 the lenient way the guest bridge's
/// HTTP `Basic` credentials and the guest agent's `/input/drain` lines
/// are read: every `=` padding byte is ignored wherever it appears,
/// missing padding is tolerated, and a lone trailing character (a
/// one-character quantum no canonical encoder emits) still yields its
/// top byte. Returns `None` for any byte outside the standard
/// alphabet. This is deliberately not the strict clipboard decoder:
/// canonical padding and zero trailing bits are not required here.
#[must_use]
pub fn base64_decode_lenient(input: &[u8]) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = input.iter().copied().filter(|byte| *byte != b'=').collect();
    let mut output = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut accumulator: u32 = 0;
        for (index, byte) in chunk.iter().enumerate() {
            accumulator |= base64_value(*byte)? << (18 - 6 * index);
        }
        let full = chunk.len() == 4;
        // The accumulator packs three 8-bit groups into its low 24 bits
        // (six bits per input byte, shifted 18/12/6/0); the big-endian
        // bytes are exactly the three groups, top byte is zero padding.
        let packed = accumulator.to_be_bytes();
        output.push(packed[1]);
        if full || chunk.len() > 2 {
            output.push(packed[2]);
        }
        if full {
            output.push(packed[3]);
        }
    }
    Some(output)
}

/// Percent-encodes `input` byte-wise: RFC 3986 unreserved bytes
/// (`A-Za-z0-9-._~`) plus every byte in `extra` pass through, everything
/// else becomes uppercase `%XX` (UTF-8 continuation bytes included).
fn percent_encode_bytes(input: &str, extra: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(input.len());
    for byte in input.bytes() {
        if matches!(
            byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~'
        ) || extra.contains(&byte)
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

/// Percent-encodes one URL path segment: RFC 3986 unreserved bytes pass
/// through, everything else (spaces and `/` included) becomes `%XX`.
#[must_use]
pub fn percent_encode_segment(segment: &str) -> String {
    percent_encode_bytes(segment, &[])
}

/// Percent-encodes a path for a `file:` URI: unreserved bytes plus the
/// `/` and `:` separators (the authority/path spelling of the URI) pass
/// through, everything else becomes `%XX`.
#[must_use]
pub fn percent_encode_path(path: &str) -> String {
    percent_encode_bytes(path, b"/:")
}

/// Percent-encodes with a caller-chosen pass-through set beyond the
/// RFC 3986 unreserved bytes: `&[]` is one segment
/// ([`percent_encode_segment`]), `b"/"` is a DAV path (a colon in a
/// file name encodes), `b"/:"` is a `file:` URI
/// ([`percent_encode_path`]). The spellings differ deliberately —
/// pick per wire format, never interchange.
#[must_use]
pub fn percent_encode_with(input: &str, extra: &[u8]) -> String {
    percent_encode_bytes(input, extra)
}

/// Splits Unix `seconds` into `(days since 1970-01-01, seconds of day)`,
/// with the second component always in `0..86_400`.
///
/// Callers holding a signed timestamp clamp it to zero first (as the
/// date-label formatters did inline) and convert; the day count then
/// feeds [`civil_from_days`] directly. Values beyond `i64::MAX` seconds
/// saturate at that bound instead of wrapping.
#[must_use]
pub fn split_unix(seconds: u64) -> (i64, i64) {
    let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
    (seconds.div_euclid(86_400), seconds.rem_euclid(86_400))
}

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

/// Formats `bytes` with binary units (`B`, `KiB`, `MiB`, `GiB`).
///
/// Values below one KiB keep the exact byte count, MiB and KiB are truncated
/// to whole units, and GiB keeps one decimal because installers are measured
/// in gigabytes.
pub fn size(bytes: u64) -> String {
    if bytes >= GIB {
        #[expect(
            clippy::cast_precision_loss,
            reason = "GiB values render to one decimal, which cannot resolve the bits past f64's 53-bit mantissa anyway"
        )]
        let gib = bytes as f64 / GIB as f64;
        format!("{:.1} GiB", gib)
    } else if bytes >= MIB {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {

    use crate::prelude::MONTH_ABBR;
    use crate::prelude::civil_from_days;
    use crate::prelude::fnv1a;
    use crate::prelude::hex_lower;
    use crate::prelude::size;
    use crate::prelude::split_unix;
    use crate::units::GIB;
    use crate::units::KIB;
    use crate::units::MIB;
    use crate::units::crc32_ieee;
    use crate::units::percent_encode_path;
    use crate::units::percent_encode_segment;
    #[test]
    fn formats_every_unit_boundary() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(KIB), "1 KiB");
        assert_eq!(size(2048), "2 KiB");
        assert_eq!(size(MIB - 1), "1023 KiB");
        assert_eq!(size(MIB), "1 MiB");
        assert_eq!(size(3 * MIB), "3 MiB");
        assert_eq!(size(GIB - 1), "1023 MiB");
        assert_eq!(size(GIB), "1.0 GiB");
        assert_eq!(size(GIB + GIB / 2), "1.5 GiB");
        assert_eq!(size(64 * GIB), "64.0 GiB");
    }

    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(20_589), (2026, 5, 16));
        assert_eq!(MONTH_ABBR[10], "Nov");
    }

    #[test]
    fn days_from_civil_inverts_civil_from_days() {
        assert_eq!(super::days_from_civil(1970, 1, 1), 0);
        assert_eq!(super::days_from_civil(2024, 2, 29), 19_782);
        assert_eq!(super::days_from_civil(2026, 5, 16), 20_589);
        // Round-trip across leap/non-leap centuries and negative days.
        for days in [-719_162, -1, 0, 1, 59, 365, 19_782, 20_589, 200_000] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(
                super::days_from_civil(year, month, day),
                days,
                "round-trip for day {days}"
            );
        }
    }

    #[test]
    fn hex_lower_encodes_two_lowercase_digits_per_byte() {
        assert_eq!(hex_lower(&[]), "");
        assert_eq!(hex_lower(&[0xde, 0xad, 0xbe, 0xef]), "deadbeef");
        assert_eq!(hex_lower(&[0x00, 0x0f, 0x10, 0xff]), "000f10ff");
    }

    #[test]
    fn fnv1a_matches_the_published_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"macos-tahoe"), 0xbb01_bf05_fea9_4c16);
    }

    #[test]
    fn split_unix_separates_days_from_seconds_of_day() {
        assert_eq!(split_unix(0), (0, 0));
        assert_eq!(split_unix(86_399), (0, 86_399));
        assert_eq!(split_unix(86_400), (1, 0));
        assert_eq!(split_unix(1_700_000_000), (19_675, 80_000));
        let (days, _) = split_unix(1_700_000_000);
        assert_eq!(civil_from_days(days), (2023, 11, 14));
    }

    #[test]
    fn unix_socket_path_limit_matches_the_platform() {
        #[cfg(windows)]
        assert_eq!(crate::units::MAX_UNIX_SOCKET_PATH, 107);
        #[cfg(not(windows))]
        assert_eq!(crate::units::MAX_UNIX_SOCKET_PATH, 103);
    }

    #[test]
    fn crc32_ieee_matches_the_published_vectors() {
        assert_eq!(crc32_ieee(b""), 0);
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            crc32_ieee(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
    }

    #[test]
    fn percent_encode_segment_keeps_only_unreserved_bytes() {
        assert_eq!(
            percent_encode_segment("clip-2-guest spaced.txt"),
            "clip-2-guest%20spaced.txt"
        );
        assert_eq!(percent_encode_segment("a+b/c"), "a%2Bb%2Fc");
        assert_eq!(percent_encode_segment("plain-._~"), "plain-._~");
        assert_eq!(
            percent_encode_segment("отчёт.txt"),
            "%D0%BE%D1%82%D1%87%D1%91%D1%82.txt"
        );
    }

    #[test]
    fn percent_encode_path_keeps_separators_and_encodes_the_rest() {
        assert_eq!(
            percent_encode_path("file:///My Docs/a:b+c.txt"),
            "file:///My%20Docs/a:b%2Bc.txt"
        );
        assert_eq!(percent_encode_path("a/b-._~c.txt"), "a/b-._~c.txt");
        assert_eq!(percent_encode_path("a+b"), "a%2Bb");
    }

    #[test]
    fn base64_encode_matches_the_shell_spelling() {
        // Vectors shared with the guest-bridge HTTP units and the
        // guest-agent share mirror.
        assert_eq!(super::base64_encode(b""), "");
        assert_eq!(super::base64_encode(b"f"), "Zg==");
        assert_eq!(super::base64_encode(b"fo"), "Zm8=");
        assert_eq!(super::base64_encode(b"ab"), "YWI=");
        assert_eq!(super::base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(
            super::base64_encode("sub/note.txt".as_bytes()),
            "c3ViL25vdGUudHh0"
        );
        assert_eq!(super::base64_encode("🚀".as_bytes()), "8J+agA==");
    }

    #[test]
    fn base64_decode_lenient_tolerates_padding_quirks() {
        // The guest-bridge HTTP vectors: padded and unpadded spellings
        // of the same payload decode identically.
        assert_eq!(
            super::base64_decode_lenient(b"YWI=").expect("padded"),
            b"ab"
        );
        assert_eq!(
            super::base64_decode_lenient(b"YWI").expect("unpadded"),
            b"ab"
        );
        assert_eq!(
            super::base64_decode_lenient(b"aGVsbG8=").expect("padded"),
            b"hello"
        );
        assert_eq!(
            super::base64_decode_lenient(b"aGVsbG8").expect("unpadded"),
            b"hello"
        );
        assert_eq!(
            super::base64_decode_lenient(b"8J+agA==").expect("emoji"),
            [0xF0, 0x9F, 0x9A, 0x80]
        );
        assert_eq!(
            super::base64_decode_lenient(b"").expect("empty"),
            Vec::<u8>::new()
        );
        // `=` bytes are dropped wherever they appear, not only at the end.
        assert_eq!(
            super::base64_decode_lenient(b"Y=W=I").expect("interior padding"),
            b"ab"
        );
        // A one-character quantum emits its top byte (`Y` is 24, so the
        // packed byte is 24 << 2 == 0x60).
        assert_eq!(super::base64_decode_lenient(b"Y"), Some(vec![0x60]));
        assert_eq!(super::base64_decode_lenient(b"a!b"), None);
        assert_eq!(super::base64_decode_lenient(b"****"), None);
    }

    #[test]
    fn base64_round_trips_every_length() {
        for len in 0..=64_usize {
            let bytes: Vec<u8> = (0..len)
                .map(|index| u8::try_from(index * 37 + len).unwrap_or(0))
                .collect();
            let encoded = super::base64_encode(&bytes);
            assert_eq!(
                super::base64_decode_lenient(encoded.as_bytes()),
                Some(bytes),
                "length {len}"
            );
        }
    }

    #[test]
    fn floating_point_part_never_rounds_units_away() {
        // The GiB branch must keep the unit even for very large values.
        assert!(size(u64::MAX).ends_with(" GiB"));
    }
}
