//! Shared formatting primitives: binary byte sizes, abbreviated month
//! names, and the days-to-civil-date conversion behind date labels.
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
    use crate::prelude::size;
    use crate::units::GIB;
    use crate::units::KIB;
    use crate::units::MIB;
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
    fn floating_point_part_never_rounds_units_away() {
        // The GiB branch must keep the unit even for very large values.
        assert!(size(u64::MAX).ends_with(" GiB"));
    }
}
