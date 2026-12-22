//! Shared formatting primitives: binary byte sizes, abbreviated month
//! names, the days-to-civil-date conversion behind date labels and the
//! UTC/HTTP date spellings built on it, and the small byte helpers
//! (lowercase hex, FNV-1a, base64, percent encoding) several callers share.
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

/// Longest day span reachable from an `i64` Unix timestamp (`i64::MAX`
/// seconds split by 86_400): about 292 billion years either side of the
/// epoch. The civil-date helpers handle every `i64` day count; this names
/// the range callers actually feed them.
pub const CIVIL_DAYS_LIMIT: i64 = i64::MAX / 86_400;

/// Days since 1970-01-01 to a proleptic Gregorian `(year, month, day)`
/// (Hinnant's algorithm). Callers own the time-of-day split.
///
/// Every `i64` day count converts: the arithmetic runs in `i128` and the
/// resulting year (about ±2.5e16 at the `i64` bounds) still fits `i64`.
/// The pair round-trips for every `i64` day: see [`days_from_civil`].
pub fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = i128::from(days_since_epoch) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    // Hinnant's ranges: doy is 0..366 and mp 0..=11, so the day is 1..=31
    // and the shifted month 1..=12; the fallbacks only document that.
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = i64::try_from(year).unwrap_or(if year.is_negative() {
        i64::MIN
    } else {
        i64::MAX
    });
    (
        if month <= 2 {
            year.saturating_add(1)
        } else {
            year
        },
        month,
        day,
    )
}

/// `(year, month, day)` to days since 1970-01-01 (Hinnant's inverse of
/// [`civil_from_days`]), for a valid proleptic Gregorian date
/// (`month` in 1..=12, `day` in 1..=31).
///
/// The arithmetic runs in `i128` and the result saturates at
/// `i64::MIN`/`i64::MAX` for years whose day count does not fit an `i64`
/// (|year| beyond about 2.5e16, outside what [`civil_from_days`] can
/// produce). The pair round-trips for every `i64` day:
/// `days_from_civil(..civil_from_days(d)) == d`.
#[must_use]
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = i128::from(year) - i128::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month_shifted = i128::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * month_shifted + 2) / 5 + i128::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    i64::try_from(days).unwrap_or(if days.is_negative() {
        i64::MIN
    } else {
        i64::MAX
    })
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
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut chunk = [0u8; 4];
    let mut len = 0;
    for &byte in input {
        if byte == b'=' {
            continue;
        }
        chunk[len] = byte;
        len += 1;
        if len == 4 {
            base64_decode_chunk(&chunk, &mut output)?;
            len = 0;
        }
    }
    if len > 0 {
        base64_decode_chunk(&chunk[..len], &mut output)?;
    }
    Some(output)
}

/// Decodes one quantum of 1..=4 filtered base64 bytes into `output`.
fn base64_decode_chunk(chunk: &[u8], output: &mut Vec<u8>) -> Option<()> {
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
    Some(())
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

/// Decodes a NUL-terminated UTF-16 buffer (a Windows `WCHAR` array) at the
/// first NUL, lossily: unpaired surrogates become `U+FFFD` instead of
/// failing. Without a NUL the whole slice is decoded. This is the one
/// spelling of the Win32 string hand-off (`&[u16]` in, `String` out) that
/// the platform probes each used to inline.
#[must_use]
pub fn utf16z_lossy(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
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

/// Seconds since the Unix epoch from the host clock, saturating at zero
/// when it reads before 1970 (a clock that has not been set yet). The
/// shared spelling of "now" for callers that only need a timestamp;
/// code that must be deterministic takes the clock as a parameter.
#[must_use]
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Formats Unix `seconds` as a UTC `YYYY-MM-DD<separator>HH:MM:SS` stamp.
///
/// The separator is the caller's: `' '` for a log-style label, `'T'` for
/// an ISO-8601 spelling (append `Z` yourself). Seconds are split with
/// Euclidean division, so a pre-epoch value renders as its proleptic
/// Gregorian date (`-1` is `1969-12-31 23:59:59`) instead of wrapping;
/// callers that want an epoch floor clamp first.
#[must_use]
pub fn format_unix_utc(seconds: i64, separator: char) -> String {
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}{separator}{:02}:{:02}:{:02}",
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}

/// Formats Unix `seconds` as an IMF-fixdate
/// (`Mon, 05 Jan 2026 12:00:00 GMT`), the `Last-Modified` spelling of
/// HTTP. Values before the epoch clamp to it: HTTP dates are not defined
/// earlier, and 1970-01-01 was a Thursday.
#[must_use]
pub fn http_date(seconds: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let seconds = seconds.max(0);
    let (days, day_seconds) = split_unix(seconds.cast_unsigned());
    let weekday = WEEKDAYS[usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0)];
    let (year, month, day) = civil_from_days(days);
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTH_ABBR[usize::try_from(month - 1).unwrap_or(0)],
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}

/// Parses an HTTP date (`Mon, 05 Jan 2026 12:00:00 GMT`) back to Unix
/// seconds, the inverse of [`http_date`].
///
/// The weekday token is structural only and not validated (HTTP recipients
/// do the same), the zone token is ignored, and the year must be a
/// four-digit-era value (`0..=9999`) so the arithmetic cannot overflow.
/// The date must exist in the proleptic Gregorian calendar (`31 Feb` is
/// rejected); a leap second (`:60`) folds into the next minute. Any
/// malformed field reads as `None`.
#[must_use]
pub fn parse_http_date(text: &str) -> Option<i64> {
    let mut fields = text.split_whitespace();
    let _weekday = fields.next()?;
    let day: u32 = fields.next()?.parse().ok()?;
    let month_name = fields.next()?;
    let month = u32::try_from(MONTH_ABBR.iter().position(|name| *name == month_name)?).ok()? + 1;
    let year: i64 = fields.next()?.parse().ok()?;
    let time = fields.next()?;
    let _zone = fields.next()?;
    if fields.next().is_some() || !(0..=9999).contains(&year) {
        return None;
    }
    let mut parts = time.split(':');
    let hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next()?.parse().ok()?;
    let second: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || day == 0 || day > 31 || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    // Only a real calendar date inverts back to itself (`31 Feb` does not).
    if civil_from_days(days) != (year, month, day) {
        return None;
    }
    Some(days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))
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

    use proptest::prelude::*;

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

    /// Parses the `YYYY-MM-DDTHH:MM:SS` stamp [`super::format_unix_utc`]
    /// emits with `'T'`, so the formatter round-trips against a reader
    /// independent of its own arithmetic.
    fn parse_utc_stamp(stamp: &str) -> Option<i64> {
        let bytes = stamp.as_bytes();
        if bytes.len() != 19
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes[10] != b'T'
            || bytes[13] != b':'
            || bytes[16] != b':'
        {
            return None;
        }
        let number = |start: usize, len: usize| -> Option<i64> {
            let part = stamp.get(start..start + len)?;
            if !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let days = super::days_from_civil(
            number(0, 4)?,
            u32::try_from(number(5, 2)?).ok()?,
            u32::try_from(number(8, 2)?).ok()?,
        );
        Some(days * 86_400 + number(11, 2)? * 3_600 + number(14, 2)? * 60 + number(17, 2)?)
    }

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
        // The first March after the epoch: 1970 is not a leap year, and
        // this day sits past the Hinnant year-of-era correction terms.
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        assert_eq!(civil_from_days(60), (1970, 3, 2));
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

    /// The extremes used to overflow (debug panic on `i64::MAX + 719_468`,
    /// release wrap). The i128 arithmetic converts them exactly, and a year
    /// whose day count cannot fit an i64 saturates instead of wrapping.
    #[test]
    fn extreme_days_and_years_do_not_overflow() {
        for days in [i64::MAX, i64::MIN, super::CIVIL_DAYS_LIMIT] {
            let (year, month, day) = civil_from_days(days);
            assert!((1..=12).contains(&month), "{days}: month {month}");
            assert!((1..=31).contains(&day), "{days}: day {day}");
            assert_eq!(
                super::days_from_civil(year, month, day),
                days,
                "round-trip for day {days}"
            );
        }
        assert_eq!(super::days_from_civil(i64::MAX, 1, 1), i64::MAX);
        assert_eq!(super::days_from_civil(i64::MIN, 1, 1), i64::MIN);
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

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no host clock, and this test reads it"
    )]
    #[test]
    fn unix_now_reads_the_host_clock() {
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("host clock after epoch")
            .as_secs();
        let value = super::unix_now();
        let after = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("host clock after epoch")
            .as_secs();
        assert!(
            before <= value && value <= after,
            "{before} <= {value} <= {after}"
        );
        assert!(value > 1_000_000_000, "host clock reads past 2001: {value}");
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

    #[test]
    fn utc_stamps_format_known_instants_including_pre_epoch() {
        use super::format_unix_utc;

        assert_eq!(format_unix_utc(0, ' '), "1970-01-01 00:00:00");
        assert_eq!(format_unix_utc(0, 'T'), "1970-01-01T00:00:00");
        assert_eq!(format_unix_utc(86_399, 'T'), "1970-01-01T23:59:59");
        assert_eq!(format_unix_utc(86_400, 'T'), "1970-01-02T00:00:00");
        // 2000-02-29T12:34:56Z: the leap day of a leap century.
        assert_eq!(format_unix_utc(951_827_696, 'T'), "2000-02-29T12:34:56");
        // The vector the day split already pins: 2023-11-14T22:13:20Z.
        assert_eq!(format_unix_utc(1_700_000_000, 'T'), "2023-11-14T22:13:20");
        // Pre-epoch seconds render the proleptic Gregorian date, not a wrap.
        assert_eq!(format_unix_utc(-1, ' '), "1969-12-31 23:59:59");
        assert_eq!(format_unix_utc(-86_400, 'T'), "1969-12-31T00:00:00");
    }

    #[test]
    fn http_dates_match_the_rfc_spelling_and_parse_back() {
        use super::{http_date, parse_http_date};

        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        // The RFC 9110 IMF-fixdate example.
        assert_eq!(http_date(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(
            http_date(-5),
            "Thu, 01 Jan 1970 00:00:00 GMT",
            "pre-epoch values clamp to the epoch"
        );
        assert_eq!(http_date(253_402_300_799), "Fri, 31 Dec 9999 23:59:59 GMT");

        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        // The weekday is structural only, as HTTP recipients treat it.
        assert_eq!(
            parse_http_date("Mon, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        // The top of every field range is accepted: day 31 of a 31-day
        // month, hour 23, minute 59, and the leap second :60, which
        // folds into the next minute.
        assert_eq!(
            parse_http_date("Mon, 31 Jan 1994 08:49:37 GMT"),
            Some(760_006_177)
        );
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 23:49:37 GMT"),
            Some(784_165_777)
        );
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:59:37 GMT"),
            Some(784_112_377)
        );
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:60 GMT"),
            Some(784_111_800)
        );
        for malformed in [
            "",
            "not a date",
            "Sun, 06 Nov 1994 08:49 GMT",
            "Sun, 06 Xxx 1994 08:49:37 GMT",
            "Sun, 00 Nov 1994 08:49:37 GMT",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:60:37 GMT",
            "Sun, 06 Nov 1994 08:49:61 GMT",
            "Sun, 06 Nov 1994 08:49:37:00 GMT",
            "Sun, 06 Nov 1994 08:49:37 GMT extra",
            "Sun, 31 Feb 1994 08:49:37 GMT",
            "Sun, 06 Nov 10000 08:49:37 GMT",
            "Sun, 06 Nov -1 08:49:37 GMT",
        ] {
            assert_eq!(parse_http_date(malformed), None, "{malformed:?}");
        }
    }

    #[test]
    fn utf16z_stops_at_the_first_nul_and_is_lossy() {
        use super::utf16z_lossy;

        assert_eq!(utf16z_lossy(&[]), "");
        assert_eq!(utf16z_lossy(&[72, 105]), "Hi");
        assert_eq!(utf16z_lossy(&[72, 105, 0, 33]), "Hi");
        assert_eq!(utf16z_lossy(&[0xd83d, 0xde00, 0]), "😀");
        assert_eq!(
            utf16z_lossy(&[0xd800]),
            "\u{fffd}",
            "a lone surrogate is lossy"
        );
    }

    proptest! {
        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn civil_dates_round_trip(days in any::<i64>()) {
            let (year, month, day) = civil_from_days(days);
            prop_assert!((1..=12).contains(&month), "month {month}");
            prop_assert!((1..=31).contains(&day), "day {day}");
            prop_assert_eq!(super::days_from_civil(year, month, day), days);
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn http_dates_round_trip(seconds in 0i64..=253_402_300_799) {
            let text = super::http_date(seconds);
            prop_assert_eq!(super::parse_http_date(&text), Some(seconds), "{}", text);
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn utc_stamps_round_trip(seconds in -1_000_000_000i64..=253_402_300_799) {
            let stamp = super::format_unix_utc(seconds, 'T');
            prop_assert_eq!(parse_utc_stamp(&stamp), Some(seconds), "{}", stamp);
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn base64_round_trips(bytes in prop::collection::vec(any::<u8>(), 0..=128)) {
            let encoded = super::base64_encode(&bytes);
            prop_assert_eq!(super::base64_decode_lenient(encoded.as_bytes()), Some(bytes));
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn utf16z_decodes_up_to_the_first_nul(
            prefix in prop::collection::vec(1u16..=u16::MAX, 0..64),
            suffix in prop::collection::vec(any::<u16>(), 0..64),
        ) {
            let mut units = prefix.clone();
            units.push(0);
            units.extend_from_slice(&suffix);
            prop_assert_eq!(super::utf16z_lossy(&units), String::from_utf16_lossy(&prefix));
        }
    }
}
