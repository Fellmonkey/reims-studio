//! User settings stored in `settings.toml`.

use serde::{Deserialize, Serialize};

use super::SETTINGS_SCHEMA_VERSION;
use super::engine::{Channel, HostOs};
use super::io::{ContractError, Validate, check_schema, is_hex_id};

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
        // Both listeners bind 127.0.0.1: one port cannot serve both.
        ContractError::require(
            self.bridge_port != self.qmp_port,
            "qmp_port",
            "must differ from bridge_port (both listen on 127.0.0.1)",
        )?;
        if !self.gpu_select.is_empty() {
            let valid = self
                .gpu_select
                .split_once(':')
                .is_some_and(|(vid, did)| is_hex_id(vid, 4) && is_hex_id(did, 4));
            ContractError::require(
                valid,
                "gpu_select",
                "must be empty or a VID:DID pair of four hex digits",
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::contracts::{Channel, ContractError, HostOs, Settings, Validate};

    fn assert_invalid(
        result: Result<(), ContractError>,
        expected_field: &'static str,
        expected_reason: &str,
    ) {
        match result {
            Err(ContractError::Invalid { field, reason }) => {
                assert_eq!(field, expected_field);
                assert_eq!(reason, expected_reason);
            }
            other => panic!(
                "expected Invalid {{ field: {expected_field:?}, reason: {expected_reason:?} }}, got {other:?}"
            ),
        }
    }

    #[test]
    fn settings_defaults_follow_the_host() {
        assert_eq!(Settings::for_host(HostOs::Windows).channel, Channel::Master);
        assert_eq!(Settings::for_host(HostOs::Linux).channel, Channel::Master);
    }

    #[test]
    fn settings_rejects_zero_ports() {
        let mut settings = Settings::for_host(HostOs::Windows);
        settings.validate().expect("default ports are valid");

        settings.bridge_port = 0;
        assert_invalid(settings.validate(), "bridge_port", "must not be 0");

        settings.bridge_port = 8080;
        settings.qmp_port = 0;
        assert_invalid(settings.validate(), "qmp_port", "must not be 0");

        settings.qmp_port = 4444;
        settings.validate().expect("non-zero ports are valid");
    }

    #[test]
    fn settings_rejects_the_same_port_for_both_local_listeners() {
        let mut settings = Settings::for_host(HostOs::Windows);
        settings.bridge_port = 4444;
        settings.qmp_port = 4444;
        assert_invalid(
            settings.validate(),
            "qmp_port",
            "must differ from bridge_port (both listen on 127.0.0.1)",
        );

        settings.qmp_port = 4445;
        settings.validate().expect("distinct ports are valid");
    }

    #[test]
    fn settings_gpu_select_accepts_empty_and_vid_did_pairs() {
        let mut settings = Settings::for_host(HostOs::Windows);
        settings
            .validate()
            .expect("empty gpu_select leaves the choice to the loader");

        settings.gpu_select = String::from("10de:2204");
        settings.validate().expect("a VID:DID pair is valid");
    }

    #[test]
    fn settings_gpu_select_rejects_malformed_pairs() {
        let mut settings = Settings::for_host(HostOs::Windows);
        for value in ["10de", "zzzz:1", "10de:2204:1"] {
            settings.gpu_select = String::from(value);
            assert_invalid(
                settings.validate(),
                "gpu_select",
                "must be empty or a VID:DID pair of four hex digits",
            );
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let raw = r#"{"schema_version":1,"channel":"master","bridge_port":8080,"qmp_port":4444,"extra":true}"#;
        let result: Result<Settings, _> = serde_json::from_str(raw);
        assert!(result.is_err());
    }
}
