//! The one link-speed spelling shared by the Windows and Linux adapter
//! backends, so the picker reads the same on both hosts.
//!
//! The policy is pinned here once:
//!
//! * no rate (`None`) and a zero rate both render as the empty string: the
//!   picker shows no trailing separator for a speed the host does not know;
//! * an exact multiple of 1000 Mbit/s renders as whole Gbps (`1000 ->
//!   "1 Gbps"`, `10000 -> "10 Gbps"`);
//! * every other rate renders as whole Mbps (`1500 -> "1500 Mbps"`): a
//!   link is never rounded up to a Gbps figure it does not have.

/// Formats a link speed in Mbit/s for the adapter picker.
///
/// `None` and `Some(0)` mean the host did not report a rate and render as
/// `""`; exact multiples of 1000 render as Gbps, everything else as Mbps.
pub(crate) fn format_link_speed_mbps(speed_mbps: Option<u64>) -> String {
    match speed_mbps {
        Some(mbps) if mbps >= 1000 && mbps % 1000 == 0 => format!("{} Gbps", mbps / 1000),
        Some(mbps) if mbps > 0 => format!("{mbps} Mbps"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::format_link_speed_mbps;

    #[test]
    fn link_speed_table_pins_the_shared_policy() {
        // Unknown and zero: empty, never "0 Mbps".
        assert_eq!(format_link_speed_mbps(None), "");
        assert_eq!(format_link_speed_mbps(Some(0)), "");
        // Sub-gigabit rates stay Mbps.
        assert_eq!(format_link_speed_mbps(Some(10)), "10 Mbps");
        assert_eq!(format_link_speed_mbps(Some(100)), "100 Mbps");
        assert_eq!(format_link_speed_mbps(Some(999)), "999 Mbps");
        // Exact multiples of 1000 are Gbps...
        assert_eq!(format_link_speed_mbps(Some(1000)), "1 Gbps");
        assert_eq!(format_link_speed_mbps(Some(10_000)), "10 Gbps");
        // ...and nothing else is rounded up to one.
        assert_eq!(format_link_speed_mbps(Some(1500)), "1500 Mbps");
        assert_eq!(format_link_speed_mbps(Some(2500)), "2500 Mbps");
        assert_eq!(format_link_speed_mbps(Some(1001)), "1001 Mbps");
        // The extreme value formats without panicking or overflowing.
        assert_eq!(
            format_link_speed_mbps(Some(u64::MAX)),
            format!("{} Mbps", u64::MAX)
        );
    }
}
