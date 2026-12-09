//! Engine bundle and release-index contracts.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::io::{
    ContractError, ROM_FILENAME_REASON, Validate, check_schema, has_extension,
    is_safe_relative_path,
};
use super::{INDEX_SCHEMA_VERSION, MANIFEST_SCHEMA_VERSION};

/// Supported host operating systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostOs {
    /// Windows 10/11 x64.
    Windows,
    /// Linux x86-64.
    Linux,
}

impl HostOs {
    /// Returns the host this binary was built for.
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

impl fmt::Display for HostOs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Windows => formatter.write_str("windows"),
            Self::Linux => formatter.write_str("linux"),
        }
    }
}

impl FromStr for HostOs {
    type Err = ContractError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            other => Err(ContractError::UnknownVariant {
                field: "os",
                value: other.to_owned(),
            }),
        }
    }
}

/// Engine release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Stable upstream revision, the default on Linux.
    Master,
    /// Latest WHPX and iGPU fixes, the default on Windows.
    Development,
    /// Reviewed local patches applied with `git apply --check` in CI.
    Patched,
}

impl Channel {
    /// Returns the default channel for a host.
    ///
    /// Only `engines-master` is published today, so every host defaults to it.
    pub fn for_host(_os: HostOs) -> Self {
        Self::Master
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Master => formatter.write_str("master"),
            Self::Development => formatter.write_str("development"),
            Self::Patched => formatter.write_str("patched"),
        }
    }
}

impl FromStr for Channel {
    type Err = ContractError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "master" => Ok(Self::Master),
            "development" => Ok(Self::Development),
            "patched" => Ok(Self::Patched),
            other => Err(ContractError::UnknownVariant {
                field: "channel",
                value: other.to_owned(),
            }),
        }
    }
}

/// Contract of one immutable engine bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct EngineManifest {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Version of the `manifest.abi_version -> QEMU CLI args` mapper.
    pub abi_version: u32,
    /// Folder name of the engine, for example `win64-development-<sha>`.
    pub engine_id: String,
    /// Host the bundle was built for.
    pub os: HostOs,
    /// Release channel of the bundle.
    pub channel: Channel,
    /// Pinned `reims-vgpu` revision.
    pub source_revision: String,
    /// Pinned `qemu-reims-vgpu` revision.
    pub qemu_revision: String,
    /// Option ROM filename inside `firmware/`, discovered by CI.
    pub rom_filename: String,
    /// Name of the video-disable device property, discovered by CI. `None`
    /// when the engine has no such property (newer upstream revisions removed
    /// the video-disabling switch entirely).
    pub video_prop_name: Option<String>,
    /// Size of `OVMF_CODE.fd`, used for the OVMF pair check.
    pub ovmf_code_size: u64,
    /// macOS versions supported by this bundle.
    pub supported_macos_range: String,
    /// VA-API driver name, present when the bundle ships a video driver.
    pub va_driver_name: Option<String>,
    /// Path of the VA-API driver files relative to the bundle.
    pub va_drivers_relpath: Option<String>,
    /// SHA256 digest of every bundled file, keyed by relative path.
    pub files: BTreeMap<String, String>,
    /// Kext paths from `guest/prebuilt/set.toml`, discovered by CI.
    pub guest_kexts: Vec<String>,
    /// Optional capabilities this build advertises, for example `vm-suspend`
    /// for live migration. Absent in older manifests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl Validate for EngineManifest {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            MANIFEST_SCHEMA_VERSION,
            "schema_version",
        )?;
        ContractError::require(self.abi_version != 0, "abi_version", "must be at least 1")?;
        ContractError::require_name("engine_id", &self.engine_id, "unsafe folder name")?;
        ContractError::require_name("rom_filename", &self.rom_filename, ROM_FILENAME_REASON)?;
        ContractError::require(
            has_extension(&self.rom_filename, "rom"),
            "rom_filename",
            ROM_FILENAME_REASON,
        )?;
        if let Some(prop) = &self.video_prop_name {
            ContractError::require(!prop.is_empty(), "video_prop_name", "must not be empty")?;
        }
        ContractError::require(
            self.ovmf_code_size != 0,
            "ovmf_code_size",
            "must be positive",
        )?;
        ContractError::require(
            !self.supported_macos_range.is_empty(),
            "supported_macos_range",
            "must not be empty",
        )?;
        ContractError::require(
            self.va_driver_name.is_some() == self.va_drivers_relpath.is_some(),
            "va_driver_name",
            "va_driver_name and va_drivers_relpath must be both set or both absent",
        )?;
        for (path, digest) in &self.files {
            ContractError::require(
                is_safe_relative_path(path),
                "files",
                format!("unsafe path: {path}"),
            )?;
            ContractError::require_sha256("files", digest, format!("{path} has no SHA256 digest"))?;
        }
        for kext in &self.guest_kexts {
            ContractError::require(
                is_safe_relative_path(kext),
                "guest_kexts",
                format!("unsafe path: {kext}"),
            )?;
        }
        for capability in &self.capabilities {
            ContractError::require(
                !capability.is_empty()
                    && capability
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "capabilities",
                format!("unsafe capability name: {capability}"),
            )?;
        }
        Ok(())
    }
}

/// One downloadable engine in the release index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct EngineRelease {
    /// Folder name of the engine archive.
    pub engine_id: String,
    /// Host the bundle was built for.
    pub os: HostOs,
    /// Release channel of the bundle.
    pub channel: Channel,
    /// ABI version declared by the bundle.
    pub abi_version: u32,
    /// SHA256 digest of the `.tar.zst` archive.
    pub archive_sha256: String,
    /// Archive size in bytes.
    pub archive_size: u64,
    /// HTTPS URL of the release asset.
    pub url: String,
    /// macOS versions supported by this bundle.
    pub supported_macos_range: String,
    /// Commit summaries since the previous engine build, if published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
    /// UTC timestamp of this engine build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_at: Option<String>,
    /// Pinned `reims-vgpu` revision recorded in the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    /// Pinned QEMU fork revision recorded in the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_revision: Option<String>,
}

impl Validate for EngineRelease {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require_name("engine_id", &self.engine_id, "unsafe folder name")?;
        ContractError::require_sha256(
            "archive_sha256",
            &self.archive_sha256,
            "must be a SHA256 digest",
        )?;
        ContractError::require(self.archive_size != 0, "archive_size", "must be positive")?;
        ContractError::require(self.url.starts_with("https://"), "url", "must use HTTPS")?;
        ContractError::require(
            !self.supported_macos_range.is_empty(),
            "supported_macos_range",
            "must not be empty",
        )?;
        Ok(())
    }
}

/// Release index published next to the engine archives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct EngineIndex {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Available engine bundles.
    pub engines: Vec<EngineRelease>,
}

impl Validate for EngineIndex {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, INDEX_SCHEMA_VERSION, "schema_version")?;
        let mut seen = std::collections::BTreeSet::new();
        for engine in &self.engines {
            engine.validate()?;
            if !seen.insert(&engine.engine_id) {
                return Err(ContractError::Duplicate {
                    field: "engine_id",
                    value: engine.engine_id.clone(),
                });
            }
        }
        Ok(())
    }
}
