//! Non-Windows adapter enumeration stub (honest `Unsupported`).

use crate::Error;

/// Lists physical adapters. Unsupported off Windows in this build.
pub fn list_adapters() -> Result<Vec<crate::Adapter>, Error> {
    Err(Error::Unsupported(
        "adapter enumeration (GetIfTable2) is Windows-only in this build",
    ))
}

/// Whether an interface is wireless. Unsupported off Windows in this build.
#[expect(
    dead_code,
    reason = "API parity with adapters_windows; consumed by uplink resolution on Windows, stubbed here"
)]
pub fn adapter_is_wireless(_index: u32) -> Result<bool, Error> {
    Err(Error::Unsupported(
        "adapter enumeration (GetIfTable2) is Windows-only in this build",
    ))
}

/// Current unicast IP addresses of an interface. Unsupported off Windows.
#[expect(
    dead_code,
    reason = "API parity with adapters_windows; consumed by the host-link provider on Windows, stubbed here"
)]
pub fn interface_ip_addresses(_index: u32) -> Result<Vec<std::net::IpAddr>, Error> {
    Err(Error::Unsupported(
        "interface address enumeration is Windows-only in this build",
    ))
}
