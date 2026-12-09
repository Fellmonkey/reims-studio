//! User settings stored in `settings.toml`.

use serde::{Deserialize, Serialize};

use super::SETTINGS_SCHEMA_VERSION;
use super::engine::{Channel, HostOs};
use super::io::{ContractError, Validate, check_schema};

/// User settings stored in `settings.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct Settings {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Selected engine channel.
    pub channel: Channel,
    /// TCP port of the guest bridge on `10.0.2.2`.
    pub bridge_port: u16,
    /// TCP port of the local QMP socket.
    pub qmp_port: u16,
    /// Vulkan GPU to give the guest, as `VID:DID` (for example `10de:2204`).
    ///
    /// Empty leaves the host's Vulkan loader to choose. When set, the bundled
    /// `VkLayer_reims_gpu_select` layer is enabled for QEMU, which is the only
    /// reliable way to pick one GPU when several report identical IDs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gpu_select: String,
}

impl Settings {
    /// Returns the default settings for a host.
    pub fn for_host(os: HostOs) -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            channel: Channel::for_host(os),
            bridge_port: 8080,
            qmp_port: 4444,
            gpu_select: String::new(),
        }
    }
}

impl Validate for Settings {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            SETTINGS_SCHEMA_VERSION,
            "schema_version",
        )?;
        ContractError::require_port("bridge_port", self.bridge_port)?;
        ContractError::require_port("qmp_port", self.qmp_port)?;
        Ok(())
    }
}
