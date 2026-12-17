//! Windows adapter enumeration through the IP Helper API (`iphlpapi.dll`).
//!
//! Direct `extern` declarations are used instead of the `windows-sys`
//! bindings: the workspace architecture gate confines `windows-sys` to the
//! platform layer. Struct layouts (`MIB_IF_ROW2` 1352 bytes,
//! `MIB_UNICASTIPADDRESS_ROW` 80 bytes on amd64) were verified against the
//! live API on the development machine.

#![cfg(windows)]

use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::NonNull;

use crate::Error;

const IF_MAX_STRING_SIZE: usize = 256;
const IF_MAX_PHYS_ADDR_LEN: usize = 32;
const IF_OPER_STATUS_UP: u32 = 1;
const IF_OPER_STATUS_NOT_PRESENT: u32 = 6;
const IF_FLAG_HARDWARE: u8 = 0x01;
const IF_FLAG_CONNECTOR_PRESENT: u8 = 0x04;

/// See [`crate::windows_pure::utf16_to_string`]; re-exported for the
/// uplink module's alias decoding.
pub(crate) use crate::windows_pure::utf16_to_string;
/// The GUID type and parser are pure value logic: they live in
/// `windows_pure` (compiled under `cfg(any(windows, test))` so Linux CI
/// tests them too) and are re-exported here so existing
/// `crate::adapters_windows::…` paths (uplink resolution, the capture
/// opener) keep working unchanged.
pub use crate::windows_pure::{Guid, parse_guid};

use crate::windows_pure::{format_link_speed, is_wireless};

/// `MIB_IF_ROW2` — exact SDK layout (1352 bytes on amd64). Tail fields are
/// kept for stride accuracy even though only a subset is consumed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MibIfRow2 {
    /// Interface LUID.
    pub interface_luid: u64,
    /// Interface index.
    pub interface_index: u32,
    /// Interface GUID.
    pub interface_guid: Guid,
    /// Interface alias (wide, 257 code units).
    pub alias: [u16; IF_MAX_STRING_SIZE + 1],
    /// Interface description (wide, 257 code units).
    pub description: [u16; IF_MAX_STRING_SIZE + 1],
    /// Physical address length.
    pub physical_address_length: u32,
    /// Physical address bytes.
    pub physical_address: [u8; IF_MAX_PHYS_ADDR_LEN],
    /// Permanent physical address bytes.
    pub permanent_physical_address: [u8; IF_MAX_PHYS_ADDR_LEN],
    /// MTU.
    pub mtu: u32,
    /// Interface type.
    pub ty: u32,
    /// Tunnel type.
    pub tunnel_type: u32,
    /// Media type.
    pub media_type: u32,
    /// Physical medium type.
    pub physical_medium_type: u32,
    /// Access type.
    pub access_type: u32,
    /// Direction type.
    pub direction_type: u32,
    /// Oper-status flags byte.
    pub interface_and_oper_status_flags: u8,
    pub flags_padding: [u8; 3],
    /// Operational status.
    pub oper_status: u32,
    /// Administrative status.
    pub admin_status: u32,
    /// Media connect state.
    pub media_connect_state: u32,
    /// Network GUID.
    pub network_guid: Guid,
    /// Connection type.
    pub connection_type: u32,
    pub connection_padding: [u8; 4],
    /// Transmit link speed (bit/s).
    pub transmit_link_speed: u64,
    /// Receive link speed (bit/s).
    pub receive_link_speed: u64,
    /// Statistics tail (in/out octet & packet counters, output queue length).
    pub statistics: [u64; 18],
}

#[cfg(target_pointer_width = "64")]
const _: [(); 1352] = [(); size_of::<MibIfRow2>()];

#[cfg(not(target_pointer_width = "64"))]
compile_error!("MIB_IF_ROW2 layout is verified for 64-bit Windows only");

#[repr(C)]
struct MibIfTable2 {
    num_entries: u32,
    _padding: u32,
    table: [MibIfRow2; 1],
}

/// One row of `MIB_IFSTACK_TABLE`: higher/lower layer interface indices.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IfStackRow {
    /// Higher-layer interface index.
    pub higher: u32,
    /// Lower-layer interface index.
    pub lower: u32,
}

#[repr(C)]
struct IfStackTable {
    num_entries: u32,
    table: [IfStackRow; 1],
}

/// `MIB_UNICASTIPADDRESS_ROW` (80 bytes on amd64) — only the address head
/// and interface index are consumed; the tail is kept for stride accuracy.
#[repr(C)]
#[derive(Clone, Copy)]
struct UnicastAddressRow {
    address: [u8; 28],
    _address_padding: [u8; 4],
    interface_luid: u64,
    interface_index: u32,
    prefix_origin: i32,
    suffix_origin: i32,
    valid_lifetime: u32,
    preferred_lifetime: u32,
    on_link_prefix_length: u8,
    skip_as_source: u8,
    _dad_padding: [u8; 2],
    dad_state: i32,
    scope_id: u32,
    creation_timestamp: i64,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 80] = [(); size_of::<UnicastAddressRow>()];

#[cfg(not(target_pointer_width = "64"))]
compile_error!("MIB_UNICASTIPADDRESS_ROW layout is verified for 64-bit Windows only");

#[repr(C)]
struct UnicastAddressTable {
    num_entries: u32,
    _padding: u32,
    table: [UnicastAddressRow; 1],
}

#[link(name = "iphlpapi")]
#[expect(
    unsafe_code,
    reason = "IP Helper FFI declarations: called only from the guarded wrappers in this module"
)]
// SAFETY: plain declarations of IP Helper functions with their documented
// Win32 signatures; the wrappers below pass out-pointers to valid stack slots
// and free every returned table exactly once through `MibTable`.
unsafe extern "system" {
    fn GetIfTable2(out: *mut *mut MibIfTable2) -> u32;
    fn GetIfEntry2(row: *mut MibIfRow2) -> u32;
    fn GetIfStackTable(out: *mut *mut IfStackTable) -> u32;
    fn GetUnicastIpAddressTable(family: u16, out: *mut *mut UnicastAddressTable) -> u32;
    fn FreeMibTable(pointer: *mut c_void);
}

/// RAII guard: every table returned by IP Helper is freed exactly once.
struct MibTable(*mut c_void);

impl Drop for MibTable {
    #[expect(
        unsafe_code,
        reason = "IP Helper FFI: the pointer came from a Get*Table call and is freed exactly once here"
    )]
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Get*Table call in this module
            // and is only released here, exactly once.
            unsafe {
                FreeMibTable(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Whether a `MIB_IF_ROW2` is a WLAN adapter; the decision itself is the
/// pure [`crate::windows_pure::is_wireless`] over the row's type fields.
fn is_wireless_row(row: &MibIfRow2) -> bool {
    is_wireless(row.ty, row.physical_medium_type)
}

/// Reads every interface row from `GetIfTable2`.
#[expect(
    unsafe_code,
    reason = "IP Helper FFI: the returned table is only read while the MibTable guard lives; row count comes from the table header"
)]
pub fn read_all_rows() -> Result<Vec<MibIfRow2>, Error> {
    let mut table: *mut MibIfTable2 = std::ptr::null_mut();
    // SAFETY: `table` is a valid out-pointer slot; on failure it stays null.
    let code = unsafe { GetIfTable2(&mut table) };
    if code != 0 {
        return Err(Error::WindowsApi {
            api: "GetIfTable2",
            code,
        });
    }
    let Some(table) = NonNull::new(table) else {
        return Err(Error::WindowsApi {
            api: "GetIfTable2",
            code: 0,
        });
    };
    let guard = MibTable(table.as_ptr().cast::<c_void>());
    // SAFETY: header/table fields are within the allocation the API sized
    // for `num_entries` rows; the slice lives only until the guard drops.
    let (num, rows_ptr) = unsafe {
        (
            (*table.as_ptr()).num_entries as usize,
            std::ptr::addr_of!((*table.as_ptr()).table).cast::<MibIfRow2>(),
        )
    };
    let rows = {
        // SAFETY: see above — `num` rows are contiguous after the header.
        let slice = unsafe { std::slice::from_raw_parts(rows_ptr, num) };
        slice.to_vec()
    };
    drop(guard);
    Ok(rows)
}

/// Lists hardware adapters (port of Go `ListAdapters`).
pub fn list_adapters() -> Result<Vec<crate::Adapter>, Error> {
    let rows = read_all_rows()?;
    let mut result: Vec<crate::Adapter> = Vec::new();
    for row in &rows {
        if row.interface_index == 0 || row.interface_guid.is_zero() {
            continue;
        }
        let guid = row.interface_guid.format();
        // A TAP-Windows adapter is a virtual miniport: it carries
        // neither the hardware nor the connector-present flag, so
        // the physical-adapter filters would hide it — yet it is a
        // first-class uplink choice (the TAP backend captures on it
        // directly, and with the media status down it reads
        // Disconnected until opened). List it by its registry
        // identity instead of the hardware flags.
        let is_tap = crate::tap_windows::is_tap_adapter_guid(&guid);
        if !is_tap
            && (row.interface_and_oper_status_flags & IF_FLAG_HARDWARE == 0
                || row.interface_and_oper_status_flags & IF_FLAG_CONNECTOR_PRESENT == 0
                || row.oper_status == IF_OPER_STATUS_NOT_PRESENT)
        {
            continue;
        }
        result.push(crate::Adapter {
            key: crate::normalize_adapter_key(&guid),
            index: row.interface_index,
            guid,
            name: utf16_to_string(&row.alias),
            description: utf16_to_string(&row.description),
            status: if row.oper_status == IF_OPER_STATUS_UP {
                "Up".to_string()
            } else {
                "Disconnected".to_string()
            },
            speed: format_link_speed(row.transmit_link_speed),
            wireless: is_wireless_row(row),
            // The hardware/connector filters above already dropped
            // loopback-shaped rows (no hardware flag), so a listed
            // Windows adapter is never loopback.
            loopback: row.ty == 24, // IF_TYPE_LOOPBACK
            is_bridge: false,
            bridge_of: None,
            members: Vec::new(),
        });
    }
    result.sort_by_key(|adapter| adapter.index);
    Ok(result)
}

/// Reads one interface row by index via `GetIfEntry2`.
#[expect(
    unsafe_code,
    reason = "IP Helper FFI: the row buffer is fully initialized (zeroed) before the call and only read afterwards"
)]
pub fn read_interface_row(index: u32) -> Result<MibIfRow2, Error> {
    if index == 0 {
        return Err(Error::AdapterMissing);
    }
    let mut row = MibIfRow2 {
        interface_luid: 0,
        interface_index: index,
        interface_guid: Guid::default(),
        alias: [0; IF_MAX_STRING_SIZE + 1],
        description: [0; IF_MAX_STRING_SIZE + 1],
        physical_address_length: 0,
        physical_address: [0; IF_MAX_PHYS_ADDR_LEN],
        permanent_physical_address: [0; IF_MAX_PHYS_ADDR_LEN],
        mtu: 0,
        ty: 0,
        tunnel_type: 0,
        media_type: 0,
        physical_medium_type: 0,
        access_type: 0,
        direction_type: 0,
        interface_and_oper_status_flags: 0,
        oper_status: 0,
        admin_status: 0,
        media_connect_state: 0,
        network_guid: Guid::default(),
        connection_type: 0,
        transmit_link_speed: 0,
        receive_link_speed: 0,
        statistics: [0; 18],
        flags_padding: [0; 3],
        connection_padding: [0; 4],
    };
    // SAFETY: `row` is a valid, aligned MIB_IF_ROW2 for the call duration.
    let code = unsafe { GetIfEntry2(&mut row) };
    if code != 0 {
        return Err(Error::AdapterMissing);
    }
    Ok(row)
}

/// Whether the interface at `index` is a WLAN adapter.
pub fn adapter_is_wireless(index: u32) -> Result<bool, Error> {
    Ok(is_wireless_row(&read_interface_row(index)?))
}

/// Reads the interface stack (`GetIfStackTable`); `ERROR_NOT_FOUND` (1168)
/// yields an empty stack, mirroring the Go implementation.
#[expect(
    unsafe_code,
    reason = "IP Helper FFI: rows are copied out before the MibTable guard frees the table; the header is 4 bytes (no padding) for this table"
)]
pub fn read_interface_stack() -> Result<Vec<IfStackRow>, Error> {
    const ERROR_NOT_FOUND: u32 = 1168;
    let mut table: *mut IfStackTable = std::ptr::null_mut();
    // SAFETY: valid out-pointer slot, null-initialized.
    let code = unsafe { GetIfStackTable(&mut table) };
    if code == ERROR_NOT_FOUND {
        return Ok(Vec::new());
    }
    if code != 0 {
        return Err(Error::WindowsApi {
            api: "GetIfStackTable",
            code,
        });
    }
    let Some(table) = NonNull::new(table) else {
        return Err(Error::WindowsApi {
            api: "GetIfStackTable",
            code: 0,
        });
    };
    let guard = MibTable(table.as_ptr().cast::<c_void>());
    // SAFETY: contiguous rows sized by the header count; copied before free.
    let (num, rows_ptr) = unsafe {
        (
            (*table.as_ptr()).num_entries as usize,
            std::ptr::addr_of!((*table.as_ptr()).table).cast::<IfStackRow>(),
        )
    };
    let rows = {
        // SAFETY: see above.
        let slice = unsafe { std::slice::from_raw_parts(rows_ptr, num) };
        slice.to_vec()
    };
    drop(guard);
    Ok(rows)
}

/// Current unicast IP addresses bound to interface `index`.
///
/// Uses `GetUnicastIpAddressTable` (AF_UNSPEC): IPv4 addresses live at
/// offset 4 of the `sockaddr_in` head, IPv6 at offset 8 of `sockaddr_in6`.
#[expect(
    unsafe_code,
    reason = "IP Helper FFI: rows are decoded while the MibTable guard lives; family bytes gate the address offsets"
)]
pub fn interface_ip_addresses(index: u32) -> Result<Vec<IpAddr>, Error> {
    let mut table: *mut UnicastAddressTable = std::ptr::null_mut();
    // SAFETY: valid out-pointer slot, null-initialized.
    let code = unsafe { GetUnicastIpAddressTable(0, &mut table) };
    if code != 0 {
        return Err(Error::WindowsApi {
            api: "GetUnicastIpAddressTable",
            code,
        });
    }
    let Some(table) = NonNull::new(table) else {
        return Ok(Vec::new());
    };
    let guard = MibTable(table.as_ptr().cast::<c_void>());
    // SAFETY: contiguous rows sized by the header count.
    let (num, rows_ptr) = unsafe {
        (
            (*table.as_ptr()).num_entries as usize,
            std::ptr::addr_of!((*table.as_ptr()).table).cast::<UnicastAddressRow>(),
        )
    };
    let mut result = Vec::new();
    for i in 0..num {
        // SAFETY: `i < num` rows are within the allocation.
        let row = unsafe { &*rows_ptr.add(i) };
        if row.interface_index != index {
            continue;
        }
        let family = u16::from_le_bytes([row.address[0], row.address[1]]);
        match family {
            2 => result.push(IpAddr::V4(Ipv4Addr::new(
                row.address[4],
                row.address[5],
                row.address[6],
                row.address[7],
            ))),
            23 => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&row.address[8..24]);
                result.push(IpAddr::V6(Ipv6Addr::from(octets)));
            }
            _ => {}
        }
    }
    drop(guard);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires live Windows IP Helper enumeration"]
    fn live_enumeration_smoke() {
        let adapters = list_adapters().unwrap_or_else(|e| panic!("{e}"));
        assert!(
            adapters.iter().all(|a| a.index != 0 && !a.guid.is_empty()),
            "adapter sanity"
        );
        for adapter in &adapters {
            let addresses = interface_ip_addresses(adapter.index);
            assert!(
                addresses.is_ok(),
                "addresses for {}: {:?}",
                adapter.index,
                addresses.err()
            );
        }
    }
}
