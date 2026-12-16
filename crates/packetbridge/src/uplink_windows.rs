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
/// The walk itself is the pure [`crate::windows_pure::select_stack_interface`]
/// over plain indices; this wrapper only projects the FFI rows/stack into
/// that shape and back (duplicate candidate indices keep the last row,
/// exactly like the previous in-place `HashMap` build).
fn select_stack_interface(
    index: u32,
    rows: &[MibIfRow2],
    stack: &[IfStackRow],
) -> Result<Option<MibIfRow2>, Error> {
    let candidates: Vec<u32> = rows
        .iter()
        .filter(|row| row_is_ip_candidate(row))
        .map(|row| row.interface_index)
        .collect();
    let pairs: Vec<(u32, u32)> = stack
        .iter()
        .map(|entry| (entry.higher, entry.lower))
        .collect();
    let selected = crate::windows_pure::select_stack_interface(index, &candidates, &pairs)?;
    Ok(selected.and_then(|selected_index| {
        rows.iter()
            .rev()
            .find(|row| row_is_ip_candidate(row) && row.interface_index == selected_index)
            .copied()
    }))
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
    // A TAP-Windows adapter reads Disconnected until its backend raises
    // the media status on open (TAP_WIN_IOCTL_SET_MEDIA_STATUS), so the
    // down-check must not refuse it before the capture opens; every other
    // adapter keeps the strict up requirement.
    if row.oper_status != 1 && !crate::tap_windows::is_tap_adapter_guid(guid) {
        return Err(Error::UplinkDown);
    }
    let wireless = match wireless_override {
        Some(value) => value,
        None => adapter_is_wireless(index)?,
    };
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&row.physical_address[..6]);

    // TAP-Windows uplink: the capture backend opens the TAP device
    // itself, so resolution must name the TAP GUID directly. The
    // IP/stack walk below would otherwise resolve a Windows-bridged
    // TAP to the bridge's carrier interface and silently switch the
    // capture to the Npcap backend on that carrier.
    if crate::tap_windows::is_tap_adapter_guid(guid) {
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
