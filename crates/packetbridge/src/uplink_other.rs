//! Non-Windows uplink resolution stub (honest `Unsupported`).

use crate::{Error, ResolvedUplink};

/// Resolves a capture GUID for one uplink. Unsupported off Windows.
pub fn resolve_uplink(
    _guid: &str,
    _index: u32,
    _wireless_override: Option<bool>,
) -> Result<ResolvedUplink, Error> {
    Err(Error::Unsupported(
        "uplink resolution (GetIfEntry2/GetIfStackTable) is Windows-only in this build",
    ))
}

/// Resolves a stored selection key. Unsupported off Windows/Linux.
pub fn resolve_by_key(_key: &str) -> Result<ResolvedUplink, Error> {
    Err(Error::Unsupported(
        "uplink resolution (GetIfEntry2/GetIfStackTable) is Windows-only in this build",
    ))
}
