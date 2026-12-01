//! Binary byte-size formatting shared by every UI surface.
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
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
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
    use super::*;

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
    fn floating_point_part_never_rounds_units_away() {
        // The GiB branch must keep the unit even for very large values.
        assert!(size(u64::MAX).ends_with(" GiB"));
    }
}
