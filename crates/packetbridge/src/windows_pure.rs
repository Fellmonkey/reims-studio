//! Pure Windows adapter/upstream helpers, extracted from the FFI modules
//! (`adapters_windows`, `uplink_windows`) so they compile and are tested on
//! every host: this module is `cfg(any(windows, test))` (the same pattern
//! as the Linux sysfs modules in `lib.rs`), while the `unsafe` IP Helper
//! wrappers that feed it stay `cfg(windows)`-only in their home modules.
//!
//! Everything here is deterministic value logic: GUID parse/format, link
//! speed formatting, UTF-16 alias decoding, the wireless-row predicate
//! and the interface-stack BFS selection. The FFI structs
//! (`MIB_IF_ROW2`, `IfStackRow`) stay in `adapters_windows`; the BFS takes
//! plain `(index, candidate)` data so no FFI layout is needed to test it.

use std::collections::{HashSet, VecDeque};

use crate::Error;

/// `IF_TYPE_IEEE80211` — value of the `Type` field for a WLAN interface.
const IF_TYPE_IEEE80211: u32 = 71;
/// `NDIS_PHYS_MED_WIRELESS_LAN` physical-medium value.
const NDIS_PHYS_MED_WIRELESS_LAN: u32 = 1;
/// `NDIS_PHYS_MED_NATIVE80211` physical-medium value.
const NDIS_PHYS_MED_NATIVE80211: u32 = 9;

/// Windows GUID in on-wire byte order.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Guid {
    /// First data field (little-endian u32 in memory).
    pub data1: u32,
    /// Second data field.
    pub data2: u16,
    /// Third data field.
    pub data3: u16,
    /// Final 8 bytes.
    pub data4: [u8; 8],
}

impl Guid {
    /// Formats as `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` (lowercase).
    pub fn format(&self) -> String {
        format!(
            "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
            self.data1,
            self.data2,
            self.data3,
            self.data4[0],
            self.data4[1],
            self.data4[2],
            self.data4[3],
            self.data4[4],
            self.data4[5],
            self.data4[6],
            self.data4[7],
        )
    }

    /// Whether every field is zero.
    pub fn is_zero(&self) -> bool {
        self.data1 == 0 && self.data2 == 0 && self.data3 == 0 && self.data4.iter().all(|&b| b == 0)
    }
}

/// Parses a GUID with optional surrounding braces (case-insensitive).
pub fn parse_guid(text: &str) -> Option<Guid> {
    let trimmed = text.trim().trim_start_matches('{').trim_end_matches('}');
    let mut parts = trimmed.split('-');
    let d1 = u32::from_str_radix(parts.next()?, 16).ok()?;
    let d2 = u16::from_str_radix(parts.next()?, 16).ok()?;
    let d3 = u16::from_str_radix(parts.next()?, 16).ok()?;
    let d4a = parts.next()?;
    let d4b = parts.next()?;
    if parts.next().is_some() || d4a.len() != 4 || d4b.len() != 12 {
        return None;
    }
    let mut data4 = [0u8; 8];
    for (i, byte) in data4.iter_mut().enumerate() {
        let slice = if i < 2 {
            &d4a[i * 2..i * 2 + 2]
        } else {
            &d4b[(i - 2) * 2..(i - 2) * 2 + 2]
        };
        *byte = u8::from_str_radix(slice, 16).ok()?;
    }
    Some(Guid {
        data1: d1,
        data2: d2,
        data3: d3,
        data4,
    })
}

/// Decodes a NUL-terminated UTF-16 field (the `MIB_IF_ROW2` alias and
/// description arrays) lossily, so one unpaired surrogate becomes U+FFFD
/// instead of failing the whole enumeration.
pub(crate) fn utf16_to_string(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

/// Whether an interface row is a WLAN adapter, from its `Type` and
/// physical-medium fields (the pure part of `adapters_windows`'
/// `is_wireless_row`).
pub(crate) fn is_wireless(if_type: u32, physical_medium: u32) -> bool {
    if_type == IF_TYPE_IEEE80211
        || physical_medium == NDIS_PHYS_MED_NATIVE80211
        || physical_medium == NDIS_PHYS_MED_WIRELESS_LAN
}

/// Human-readable transmit link speed. `0` and the `u64::MAX` sentinel
/// both read as `"0 Mbps"` (the host does not report a real rate then);
/// otherwise the value rounds to the nearest whole Gbps/Mbps, mirroring
/// the Go formatting.
pub(crate) fn format_link_speed(bits_per_sec: u64) -> String {
    if bits_per_sec == 0 || bits_per_sec == u64::MAX {
        return "0 Mbps".to_string();
    }
    // Integer rounding mirrors Go's %.0f for display purposes.
    if bits_per_sec >= 1_000_000_000 {
        format!("{} Gbps", (bits_per_sec + 500_000_000) / 1_000_000_000)
    } else {
        format!("{} Mbps", (bits_per_sec + 500_000) / 1_000_000)
    }
}

/// BFS over the interface stack from `index`; returns the single reachable
/// IP-carrying upper interface *index*, mirroring Go
/// `selectStackInterface`. `candidates` are the interface indices that
/// pass the IP-candidate filter; `stack` holds `(higher, lower)` pairs.
/// Walking stops at a candidate (candidates are never traversed through),
/// and two distinct reachable candidates are [`Error::AdapterAmbiguous`].
pub(crate) fn select_stack_interface(
    index: u32,
    candidates: &[u32],
    stack: &[(u32, u32)],
) -> Result<Option<u32>, Error> {
    let mut upper: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for &(higher, lower) in stack {
        upper.entry(lower).or_default().push(higher);
    }
    let mut visited: HashSet<u32> = HashSet::from([index]);
    let mut queue: VecDeque<u32> = VecDeque::from([index]);
    let mut selected: Option<u32> = None;
    while let Some(current) = queue.pop_front() {
        if let Some(nexts) = upper.get(&current) {
            for &next in nexts {
                if next == 0 || !visited.insert(next) {
                    continue;
                }
                if candidates.contains(&next) {
                    if selected.is_some() {
                        return Err(Error::AdapterAmbiguous);
                    }
                    selected = Some(next);
                    continue;
                }
                queue.push_back(next);
            }
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_round_trip() {
        let guid = Guid {
            data1: 0x1234_5678,
            data2: 0x9abc,
            data3: 0xdef0,
            data4: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
        };
        let text = guid.format();
        assert_eq!(text, "{12345678-9abc-def0-1122-334455667788}");
        assert_eq!(parse_guid(&text), Some(guid));
        assert_eq!(
            parse_guid("12345678-9ABC-DEF0-1122-334455667788"),
            Some(guid)
        );
        assert_eq!(parse_guid("not-a-guid"), None);
        assert_eq!(
            parse_guid("{12345678-9abc-def0-1122-334455667788}"),
            Some(guid)
        );
        assert!(Guid::default().is_zero());
        assert!(!guid.is_zero());
    }

    #[test]
    fn link_speed_formats_and_rounds_like_the_go_display() {
        assert_eq!(format_link_speed(0), "0 Mbps");
        assert_eq!(format_link_speed(u64::MAX), "0 Mbps");
        assert_eq!(format_link_speed(1_000_000), "1 Mbps");
        assert_eq!(format_link_speed(999_999_999), "1000 Mbps");
        assert_eq!(format_link_speed(1_000_000_000), "1 Gbps");
        assert_eq!(format_link_speed(1_499_999_999), "1 Gbps");
        assert_eq!(format_link_speed(1_500_000_000), "2 Gbps");
        assert_eq!(format_link_speed(10_000_000_000), "10 Gbps");
    }

    #[test]
    fn utf16_decoding_stops_at_the_nul_and_tolerates_surrogates() {
        assert_eq!(utf16_to_string(&[]), "");
        assert_eq!(utf16_to_string(&[0, 65]), "");
        assert_eq!(utf16_to_string(&[72, 105, 0, 33]), "Hi");
        // No terminator: the whole slice is the field.
        assert_eq!(utf16_to_string(&[72, 105]), "Hi");
        // An unpaired surrogate degrades to U+FFFD, never a panic.
        assert_eq!(utf16_to_string(&[0xd800, 0]), "\u{fffd}");
        // A valid surrogate pair (U+1F600) decodes intact.
        assert_eq!(utf16_to_string(&[0xd83d, 0xde00, 0]), "\u{1f600}");
    }

    #[test]
    fn wireless_predicate_covers_type_and_both_media_markers() {
        assert!(is_wireless(IF_TYPE_IEEE80211, 0));
        assert!(is_wireless(6, NDIS_PHYS_MED_NATIVE80211));
        assert!(is_wireless(6, NDIS_PHYS_MED_WIRELESS_LAN));
        assert!(!is_wireless(6, 0));
        assert!(!is_wireless(24, 14));
    }

    #[test]
    fn stack_bfs_selects_single_upper_carrier() {
        // Physical 10 -> filter 20 -> IP carrier 30.
        let candidates = [10, 30];
        let stack = [(20, 10), (30, 20)];
        let selected =
            select_stack_interface(10, &candidates, &stack).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(selected, Some(30));
    }

    #[test]
    fn stack_bfs_rejects_ambiguous_carriers() {
        let candidates = [10, 30, 40];
        let stack = [(30, 10), (40, 10)];
        let err = select_stack_interface(10, &candidates, &stack)
            .err()
            .unwrap_or_else(|| panic!("must be ambiguous"));
        assert!(matches!(err, Error::AdapterAmbiguous));
    }

    #[test]
    fn stack_bfs_without_carrier_returns_none() {
        // 10 is not a candidate (down/loopback-shaped rows are filtered
        // by the caller), and 20 is not one either.
        let candidates: [u32; 0] = [];
        let stack = [(20, 10)];
        let selected =
            select_stack_interface(10, &candidates, &stack).unwrap_or_else(|e| panic!("{e}"));
        assert!(selected.is_none());
    }

    #[test]
    fn stack_bfs_tolerates_cycles_and_zero_indices() {
        // 10 -> 20 -> 10 ... must terminate with no carrier, and a 0
        // "higher" entry is skipped like the Go walk skips it.
        let stack = [(20, 10), (10, 20), (0, 10)];
        let selected = select_stack_interface(10, &[], &stack).unwrap_or_else(|e| panic!("{e}"));
        assert!(selected.is_none());
    }
}
