//! Uplink resolution: pick the Npcap capture GUID for a selected adapter.
//!
//! Port of Go `resolveInterface`/`selectStackInterface` with one documented
//! MVP simplification: Go asks `net.Interfaces()` whether the physical
//! index directly carries the IP stack. This port approximates that check
//! with "the interface has unicast IP addresses" via
//! `GetUnicastIpAddressTable`; when it does not (e.g. Hyper-V took over the
//! physical NIC), the interface-stack BFS over `GetIfStackTable` picks the
//! single upper IP-carrying interface, and when the stack yields nothing
//! the physical row's own GUID is used so a dedicated L2-only uplink still
//! bridges.

#![cfg(windows)]

use std::collections::{HashMap, HashSet, VecDeque};

use crate::adapters_windows::{
    IfStackRow, MibIfRow2, adapter_is_wireless, interface_ip_addresses, parse_guid, read_all_rows,
    read_interface_row, utf16_to_string,
};

/// The interface alias of a row (the user-visible name).
fn utf16_alias(row: &MibIfRow2) -> String {
    utf16_to_string(&row.alias)
}
use crate::{Error, ResolvedUplink};

fn row_is_ip_candidate(row: &MibIfRow2) -> bool {
    // Approximation of Go's net.Interface filter (up, not loopback/ptp,
    // 6-byte MAC) over GetIfTable2 rows.
    row.interface_index != 0
        && row.oper_status == 1
        && row.physical_address_length == 6
        && row.ty != 24 // IF_TYPE_LOOPBACK
        && row.ty != 131 // IF_TYPE_PPP (point-to-point)
}

/// BFS over the interface stack from `index`; returns the single reachable
/// IP-carrying upper interface row, mirroring Go `selectStackInterface`.
fn select_stack_interface(
    index: u32,
    rows: &[MibIfRow2],
    stack: &[IfStackRow],
) -> Result<Option<MibIfRow2>, Error> {
    let by_index: HashMap<u32, &MibIfRow2> = rows
        .iter()
        .filter(|row| row_is_ip_candidate(row))
        .map(|row| (row.interface_index, row))
        .collect();
    let mut upper: HashMap<u32, Vec<u32>> = HashMap::new();
    for entry in stack {
        upper.entry(entry.lower).or_default().push(entry.higher);
    }
    let mut visited: HashSet<u32> = HashSet::from([index]);
    let mut queue: VecDeque<u32> = VecDeque::from([index]);
    let mut selected: Option<&MibIfRow2> = None;
    while let Some(current) = queue.pop_front() {
        if let Some(nexts) = upper.get(&current) {
            for &next in nexts {
                if next == 0 || !visited.insert(next) {
                    continue;
                }
                if let Some(row) = by_index.get(&next) {
                    if selected.is_some() {
                        return Err(Error::AdapterAmbiguous);
                    }
                    selected = Some(row);
                    continue;
                }
                queue.push_back(next);
            }
        }
    }
    Ok(selected.copied())
}

/// Resolves the capture GUID, MAC and MTU for one selected uplink.
pub fn resolve_uplink(
    guid: &str,
    index: u32,
    wireless_override: Option<bool>,
) -> Result<ResolvedUplink, Error> {
    let expected = parse_guid(guid).ok_or(Error::AdapterGuidInvalid)?;
    let row = read_interface_row(index)?;
    if row.interface_guid != expected || row.physical_address_length != 6 {
        return Err(Error::AdapterMissing);
    }
    if row.oper_status != 1 {
        return Err(Error::UplinkDown);
    }
    let wireless = match wireless_override {
        Some(value) => value,
        None => adapter_is_wireless(index)?,
    };
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&row.physical_address[..6]);

    // Direct carrier: the physical interface itself carries IP addresses.
    if interface_ip_addresses(index).is_ok_and(|addrs| !addrs.is_empty()) {
        return Ok(ResolvedUplink {
            key: crate::normalize_adapter_key(guid),
            name: utf16_alias(&row),
            physical_index: index,
            carrier_index: index,
            capture_guid: row.interface_guid.format(),
            mac,
            mtu: row.mtu,
            wireless,
            is_bridge: false,
            bridge_of: None,
        });
    }

    let stack = crate::adapters_windows::read_interface_stack().unwrap_or_default();
    let rows = read_all_rows()?;
    if let Some(carrier) = select_stack_interface(index, &rows, &stack)? {
        let mut carrier_mac = [0u8; 6];
        carrier_mac.copy_from_slice(&carrier.physical_address[..6]);
        return Ok(ResolvedUplink {
            key: crate::normalize_adapter_key(guid),
            name: utf16_alias(&carrier),
            physical_index: index,
            carrier_index: carrier.interface_index,
            capture_guid: carrier.interface_guid.format(),
            mac: carrier_mac,
            mtu: carrier.mtu,
            wireless,
            is_bridge: false,
            bridge_of: None,
        });
    }

    // Dedicated L2-only uplink: bridge on the physical GUID itself.
    Ok(ResolvedUplink {
        key: crate::normalize_adapter_key(guid),
        name: utf16_alias(&row),
        physical_index: index,
        carrier_index: index,
        capture_guid: row.interface_guid.format(),
        mac,
        mtu: row.mtu,
        wireless,
        is_bridge: false,
        bridge_of: None,
    })
}

/// Resolves a stored selection key (either GUID spelling) to its
/// uplink: the adapter whose normalized GUID matches, then the usual
/// GUID+index resolution. This is the single matching point the app
/// lifecycle delegates to, so `"{GUID}"` values saved by older builds
/// keep matching.
pub fn resolve_by_key(key: &str) -> Result<ResolvedUplink, Error> {
    let wanted = crate::normalize_adapter_key(key);
    if wanted.is_empty() {
        return Err(Error::AdapterMissing);
    }
    let adapters = crate::adapters_windows::list_adapters()?;
    let adapter = adapters
        .iter()
        .find(|adapter| crate::adapter_matches_key(adapter, key))
        .ok_or(Error::AdapterMissing)?;
    resolve_uplink(&adapter.guid, adapter.index, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters_windows::{Guid, MibIfRow2};

    fn row(index: u32, oper: u32, ty: u32) -> MibIfRow2 {
        let mut row = MibIfRow2 {
            interface_luid: 0,
            interface_index: index,
            interface_guid: Guid::default(),
            alias: [0; 257],
            description: [0; 257],
            physical_address_length: 6,
            physical_address: [0; 32],
            permanent_physical_address: [0; 32],
            mtu: 1500,
            ty,
            tunnel_type: 0,
            media_type: 0,
            physical_medium_type: 0,
            access_type: 0,
            direction_type: 0,
            interface_and_oper_status_flags: 0,
            flags_padding: [0; 3],
            oper_status: oper,
            admin_status: 0,
            media_connect_state: 0,
            network_guid: Guid::default(),
            connection_type: 0,
            connection_padding: [0; 4],
            transmit_link_speed: 0,
            receive_link_speed: 0,
            statistics: [0; 18],
        };
        row.physical_address[0] = 0x02;
        row
    }

    #[test]
    fn stack_bfs_selects_single_upper_carrier() {
        // Physical 10 -> filter 20 -> IP carrier 30.
        let rows = vec![row(10, 1, 6), row(30, 1, 6)];
        let stack = vec![
            IfStackRow {
                higher: 20,
                lower: 10,
            },
            IfStackRow {
                higher: 30,
                lower: 20,
            },
        ];
        let selected = select_stack_interface(10, &rows, &stack).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(selected.map(|r| r.interface_index), Some(30));
    }

    #[test]
    fn stack_bfs_rejects_ambiguous_carriers() {
        let rows = vec![row(10, 1, 6), row(30, 1, 6), row(40, 1, 6)];
        let stack = vec![
            IfStackRow {
                higher: 30,
                lower: 10,
            },
            IfStackRow {
                higher: 40,
                lower: 10,
            },
        ];
        let err = select_stack_interface(10, &rows, &stack)
            .err()
            .unwrap_or_else(|| panic!("must be ambiguous"));
        assert!(matches!(err, Error::AdapterAmbiguous));
    }

    #[test]
    fn stack_bfs_without_carrier_returns_none() {
        let rows = vec![row(10, 2, 6)];
        let stack = vec![IfStackRow {
            higher: 20,
            lower: 10,
        }];
        let selected = select_stack_interface(10, &rows, &stack).unwrap_or_else(|e| panic!("{e}"));
        assert!(selected.is_none());
    }
}
