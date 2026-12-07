//! Versioned on-disk contracts shared by the launcher and the engine manager.
//!
//! # Quick start
//!
//! ```no_run
//! use reims_core::contracts::{load_toml, Settings};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let settings: Settings = load_toml(std::path::Path::new("settings.toml"))?;
//! println!("engine channel: {}", settings.channel);
//! # Ok(())
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::net::Ipv4Addr;
use std::ops::RangeInclusive;
use std::path::Path;
use std::str::FromStr;

use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Schema version of `manifest.json`.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Schema version of `index.json`.
pub const INDEX_SCHEMA_VERSION: u32 = 1;
/// Schema version of `settings.toml`.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;
/// Schema version of `vm.toml`.
pub const VM_SCHEMA_VERSION: u32 = 1;
/// Schema version of `smbios.toml`.
pub const SMBIOS_SCHEMA_VERSION: u32 = 1;
/// Schema version of `host_profiles/<fingerprint>.toml`.
pub const HOST_PROFILE_SCHEMA_VERSION: u32 = 1;
/// Schema version of `signatures.json`.
pub const SIGNATURES_SCHEMA_VERSION: u32 = 1;

/// Guest RAM range accepted in `vm.toml`, in MiB.
pub const RAM_MIB_RANGE: RangeInclusive<u64> = 2048..=262_144;
/// vCPU range accepted in `vm.toml`.
pub const VCPU_RANGE: RangeInclusive<u32> = 1..=64;
/// Display width range accepted in `vm.toml`, in pixels.
pub const RESOLUTION_WIDTH_RANGE: RangeInclusive<u32> = 640..=7680;
/// Display height range accepted in `vm.toml`, in pixels.
pub const RESOLUTION_HEIGHT_RANGE: RangeInclusive<u32> = 480..=4320;
/// `OpenCore` `ScanPolicy` used while macOS installs.
pub const SCAN_POLICY_INSTALL: u32 = 983_811;
/// `OpenCore` `ScanPolicy` used after installation.
pub const SCAN_POLICY_RUNTIME: u32 = 983_299;

/// A filesystem failure together with the path that failed.
///
/// [`fmt::Display`] renders `path: reason`, which is the exact suffix every
/// caller-specific message uses (`cannot read …`, `cannot access …`,
/// `log rotation failed for …`). The underlying [`std::io::Error`] stays
/// reachable through [`std::error::Error::source`].
#[derive(Debug)]
pub struct IoError {
    path: String,
    source: std::io::Error,
}

impl IoError {
    /// Wraps `source` with the printable form of `path`.
    pub fn new(path: &Path, source: std::io::Error) -> Self {
        Self {
            path: path.display().to_string(),
            source,
        }
    }

    /// Returns the path exactly as it was formatted when the error was built.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the underlying I/O failure.
    pub fn source_error(&self) -> &std::io::Error {
        &self.source
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path, self.source)
    }
}

impl std::error::Error for IoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Failures while reading, parsing or validating a contract file.
#[derive(Debug, Error)]
pub enum ContractError {
    /// The file could not be read.
    #[error("cannot read {0}")]
    Io(#[from] IoError),
    /// The file is not valid JSON.
    #[error("invalid JSON in {path}: {source}")]
    Json {
        /// Path that failed.
        path: String,
        /// Underlying parse failure.
        #[source]
        source: serde_json::Error,
    },
    /// The file is not valid TOML.
    #[error("invalid TOML in {path}: {source}")]
    Toml {
        /// Path that failed.
        path: String,
        /// Underlying parse failure.
        #[source]
        source: toml::de::Error,
    },
    /// A field has an invalid value.
    #[error("{field}: {reason}")]
    Invalid {
        /// Name of the offending field.
        field: &'static str,
        /// Why the value was rejected.
        reason: String,
    },
    /// A value that must be unique occurs twice.
    #[error("duplicate {field}: {value}")]
    Duplicate {
        /// Name of the field.
        field: &'static str,
        /// Offending value.
        value: String,
    },
    /// A crash signature contains an invalid regular expression.
    #[error("signature {id}: invalid pattern: {source}")]
    Pattern {
        /// Signature identifier.
        id: String,
        /// Regex failure.
        #[source]
        source: regex::Error,
    },
    /// A string does not name any variant of an enumerated field.
    #[error("unknown {field}: {value}")]
    UnknownVariant {
        /// Name of the field.
        field: &'static str,
        /// Offending value.
        value: String,
    },
}

impl ContractError {
    fn invalid(field: &'static str, reason: impl Into<String>) -> Self {
        Self::Invalid {
            field,
            reason: reason.into(),
        }
    }

    /// Returns [`ContractError::Invalid`] unless `condition` holds.
    ///
    /// Validators read as a list of invariants instead of repeated
    /// `if !… { return Err(…) }` blocks.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` and `reason` when
    /// `condition` is false.
    pub fn require(
        condition: bool,
        field: &'static str,
        reason: impl Into<String>,
    ) -> Result<(), Self> {
        if condition {
            Ok(())
        } else {
            Err(Self::invalid(field, reason))
        }
    }

    /// Returns [`ContractError::Invalid`] unless `value` is a safe single path
    /// component, as defined by [`is_safe_name`].
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` and `reason` when
    /// `value` is unsafe.
    pub fn require_name(
        field: &'static str,
        value: &str,
        reason: impl Into<String>,
    ) -> Result<(), Self> {
        Self::require(is_safe_name(value), field, reason)
    }

    /// Returns [`ContractError::Invalid`] when `value` is port 0.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` when `value` is 0.
    pub fn require_port(field: &'static str, value: u16) -> Result<(), Self> {
        Self::require(value != 0, field, "must not be 0")
    }

    /// Returns [`ContractError::Invalid`] unless `value` is a SHA256 digest of
    /// 64 hexadecimal characters.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` and `reason` when
    /// `value` is not a digest.
    pub fn require_sha256(
        field: &'static str,
        value: &str,
        reason: impl Into<String>,
    ) -> Result<(), Self> {
        Self::require(is_sha256(value), field, reason)
    }
}

/// A contract that validates its own invariants after deserialization.
pub trait Validate {
    /// Checks the invariants that serde cannot express.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError`] when a field violates the contract.
    fn validate(&self) -> Result<(), ContractError> {
        Ok(())
    }
}

/// Reads and validates a JSON contract file.
///
/// # Errors
///
/// Returns [`ContractError`] on I/O, JSON or validation failure.
pub fn load_json<T: DeserializeOwned + Validate>(path: &Path) -> Result<T, ContractError> {
    let raw = std::fs::read_to_string(path).map_err(|source| IoError::new(path, source))?;
    parse_json(&raw, path)
}

/// Parses and validates a JSON document.
///
/// # Errors
///
/// Returns [`ContractError`] on JSON or validation failure.
pub fn parse_json<T: DeserializeOwned + Validate>(
    raw: &str,
    path: &Path,
) -> Result<T, ContractError> {
    let value: T = serde_json::from_str(raw).map_err(|source| ContractError::Json {
        path: path.display().to_string(),
        source,
    })?;
    value.validate()?;
    Ok(value)
}

/// Reads and validates a TOML contract file.
///
/// # Errors
///
/// Returns [`ContractError`] on I/O, TOML or validation failure.
pub fn load_toml<T: DeserializeOwned + Validate>(path: &Path) -> Result<T, ContractError> {
    let raw = std::fs::read_to_string(path).map_err(|source| IoError::new(path, source))?;
    parse_toml(&raw, path)
}

/// Parses and validates a TOML document.
///
/// # Errors
///
/// Returns [`ContractError`] on TOML or validation failure.
pub fn parse_toml<T: DeserializeOwned + Validate>(
    raw: &str,
    path: &Path,
) -> Result<T, ContractError> {
    let value: T = toml::from_str(raw).map_err(|source| ContractError::Toml {
        path: path.display().to_string(),
        source,
    })?;
    value.validate()?;
    Ok(value)
}

/// Whether `value` looks like a SHA256 digest: 64 hexadecimal digits.
pub fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_hex_id(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The 8-byte signature every PNG stream starts with, shared by the
/// platform clipboard reader and the guest bridge so the two spellings
/// cannot drift.
pub const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Returns true when `value` is a safe single path component.
///
/// A safe name is non-empty, at most 255 bytes long, is neither `.` nor `..`,
/// does not start with `.`, and contains no `/`, `\`, NUL or other control
/// character. It can be joined onto a directory without escaping it.
///
/// This is the *permissive* policy (unicode and internal spaces allowed):
/// the guest bridge's `/files/` portal uses it directly. Clipboard file
/// names are stricter (ASCII, 128 bytes, no edge spaces) and live in the
/// guest bridge as `is_valid_clipboard_name`; shared-folder ids use the
/// same permissive check here plus the reserved-`share` exclusion in
/// [`SharedFolder`]'s validation.
pub fn is_safe_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value != "."
        && value != ".."
        && !value.starts_with('.')
        && !value
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '\0') || c.is_control())
}

fn has_extension(value: &str, extension: &str) -> bool {
    Path::new(value)
        .extension()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(extension))
}

/// Reason reported by both checks that constrain `EngineManifest::rom_filename`.
const ROM_FILENAME_REASON: &str = "must be a relative .rom filename";

fn has_windows_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_safe_relative_path(value: &str) -> bool {
    !value.is_empty()
        && !has_windows_prefix(value)
        && !value.starts_with(['/', '\\'])
        && !value.contains('\0')
        && !value
            .split(['/', '\\'])
            .any(|part| part.is_empty() || part == "." || part == "..")
}

/// Returns true when `value` is a colon-separated six-byte MAC address.
pub fn is_mac_address(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    parts.len() == 6 && parts.iter().all(|part| is_hex_id(part, 2))
}

fn check_schema(value: u32, expected: u32, field: &'static str) -> Result<(), ContractError> {
    if value == expected {
        Ok(())
    } else {
        Err(ContractError::invalid(
            field,
            format!("unsupported version {value}, expected {expected}"),
        ))
    }
}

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

/// Screen resolution stored in `vm.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct Resolution {
    /// Horizontal pixels.
    pub width: u32,
    /// Vertical pixels.
    pub height: u32,
}

impl Default for Resolution {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

/// Pixel density of the guest display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HiDpi {
    /// One physical pixel per logical pixel.
    #[serde(rename = "1x")]
    OneX,
    /// Two physical pixels per logical pixel.
    #[serde(rename = "2x")]
    TwoX,
}

/// Guest graphics adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsMode {
    /// `reims-graphics-pci` at PCI slot `0x3`.
    Reims,
    /// Safe Mode with `vmware-svga`, capped at 1080p.
    SvgaSafe,
    /// Driver isolation with `lavapipe`, Linux diagnostics only.
    Lavapipe,
}

/// System disk controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskBus {
    /// `NVMe` at `addr=0xa`, the default.
    Nvme,
    /// Legacy SATA for macOS 11-13.
    SataLegacy,
}

/// A USB device passed through with `usb-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct UsbDevice {
    /// Vendor ID as four hexadecimal digits.
    pub vid: String,
    /// Product ID as four hexadecimal digits.
    pub pid: String,
}

impl Validate for UsbDevice {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(is_hex_id(&self.vid, 4), "vid", "expected four hex digits")?;
        ContractError::require(is_hex_id(&self.pid, 4), "pid", "expected four hex digits")?;
        Ok(())
    }
}

/// The protocol a forwarded host port speaks, as QEMU's `hostfwd` spells it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardProtocol {
    /// TCP, the default.
    #[default]
    Tcp,
    /// UDP.
    Udp,
}

impl ForwardProtocol {
    /// The QEMU spelling of this protocol.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            ForwardProtocol::Tcp => "tcp",
            ForwardProtocol::Udp => "udp",
        }
    }
}

/// The host address a forwarded port binds: this host alone, or every interface, so the
/// guest's service is reachable from the host's network. It never names one interface:
/// an address picked where the VM was made goes stale when the host's network changes,
/// where binding every interface does not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardBind {
    /// 127.0.0.1: reachable from this host only. The default.
    #[default]
    Loopback,
    /// 0.0.0.0: every host interface, the host's network included.
    All,
}

impl ForwardBind {
    /// The host address QEMU binds for this choice.
    #[must_use]
    pub const fn addr(self) -> &'static str {
        match self {
            ForwardBind::Loopback => "127.0.0.1",
            ForwardBind::All => "0.0.0.0",
        }
    }
}

/// One host port forwarded into the guest over user networking: QEMU's `hostfwd`, as
/// `reims-ctl create --forward` spells it. Stored in `vm.toml` under `forwards`, one
/// entry per `[[forwards]]` table; an empty list leaves the command line unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct GuestForward {
    /// The protocol it speaks. TCP unless named.
    #[serde(default)]
    pub protocol: ForwardProtocol,
    /// The host address it binds. This host alone unless it binds every interface.
    #[serde(default)]
    pub bind: ForwardBind,
    /// The host port it listens on.
    pub host_port: u16,
    /// The guest address it forwards to, where one is named (an IPv4 address in text).
    /// Absent is user networking's own guest address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_addr: Option<String>,
    /// The guest port it forwards to.
    pub guest_port: u16,
}

impl GuestForward {
    /// A forward as named, with no guest address.
    #[must_use]
    pub const fn new(
        protocol: ForwardProtocol,
        bind: ForwardBind,
        host_port: u16,
        guest_port: u16,
    ) -> Self {
        Self {
            protocol,
            bind,
            host_port,
            guest_addr: None,
            guest_port,
        }
    }

    /// SSH on this host alone: host port 2222 to the guest's SSH port.
    #[must_use]
    pub const fn ssh_loopback() -> Self {
        Self::new(ForwardProtocol::Tcp, ForwardBind::Loopback, 2222, 22)
    }

    /// The guest's file sharing on every host interface: host port 1445 (445 is the
    /// host's own file sharing on Windows) to the guest's SMB port.
    #[must_use]
    pub const fn smb_lan() -> Self {
        Self::new(ForwardProtocol::Tcp, ForwardBind::All, 1445, 445)
    }

    /// The guest's Screen Sharing on every host interface: host port 5900 to its own.
    #[must_use]
    pub const fn screen_sharing_lan() -> Self {
        Self::new(ForwardProtocol::Tcp, ForwardBind::All, 5900, 5900)
    }

    /// This forward as QEMU's `hostfwd` takes it: `tcp:0.0.0.0:1445-:445`, with the
    /// guest address where one is named.
    #[must_use]
    pub fn hostfwd(&self) -> String {
        let guest = match &self.guest_addr {
            Some(addr) => format!("{addr}:{}", self.guest_port),
            None => format!(":{}", self.guest_port),
        };
        format!(
            "{}:{}:{}-{}",
            self.protocol.as_str(),
            self.bind.addr(),
            self.host_port,
            guest
        )
    }
}

impl Validate for GuestForward {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require_port("forwards.host_port", self.host_port)?;
        ContractError::require_port("forwards.guest_port", self.guest_port)?;
        if let Some(addr) = &self.guest_addr {
            ContractError::require(
                addr.parse::<Ipv4Addr>().is_ok(),
                "forwards.guest_addr",
                "expected an IPv4 address",
            )?;
        }
        Ok(())
    }
}

/// What a host modifier becomes in the guest, for one row of
/// [`KeymapConfig`].
///
/// The guest is always macOS, where Copy is Cmd+C, not Ctrl+C — a Windows
/// or Linux host user naming `ctrl+c` almost always means the copy shortcut,
/// while automation naming it may mean a literal Ctrl (a terminal's SIGINT,
/// `ctrl+alt+delete`). The mapping is therefore per modifier, not one global
/// profile: each host modifier group can keep its meaning, borrow another
/// modifier's, or be dropped. Serialized as the QEMU-facing name (`meta`
/// means the `meta_l` qcode); friendly spellings (`cmd`, `option`, …) are
/// normalized by the chord parser before this mapping applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModTarget {
    /// The guest's Ctrl.
    Ctrl,
    /// The guest's Alt (Option on a macOS keyboard).
    Alt,
    /// The guest's Cmd (QEMU `meta_l`).
    Meta,
    /// The guest's Shift. Only meaningful for the Shift row of
    /// [`KeymapConfig`], which targets Shift by default.
    Shift,
    /// The modifier is dropped from the chord.
    None,
}

/// Which preset a [`KeymapConfig`] currently equals, for the settings UI:
/// the raw defaults, the macOS-shortcuts preset, or anything in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapPreset {
    /// Every modifier keeps its host meaning (Ctrl→Ctrl, Alt→Alt, ⌘→⌘).
    Raw,
    /// The host's Ctrl acts as the guest's Cmd; Alt stays Option.
    Mac,
    /// Some modifier row diverges from both presets.
    Custom,
}

/// One whole-chord reassignment: when the host chord named by `host`
/// (by canonical spelling, see the chord parser) is sent, `guest` is sent
/// instead — through the per-modifier mapping, never re-matched against
/// the binding list. First match in stored order wins. Bindings apply to
/// the CLI `key` command only; the guest-setup typer always uses the
/// modifier mapping alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct KeyBinding {
    /// The host chord that triggers this binding, as typed.
    pub host: String,
    /// The guest chord sent in its place, as typed.
    pub guest: String,
}

/// Default for the Ctrl row when a `[keymap]` table omits it.
const fn default_ctrl_target() -> ModTarget {
    ModTarget::Ctrl
}

/// Default for the Alt row when a `[keymap]` table omits it.
const fn default_alt_target() -> ModTarget {
    ModTarget::Alt
}

/// Default for the Super row when a `[keymap]` table omits it.
const fn default_super_target() -> ModTarget {
    ModTarget::Meta
}

/// Default for the Shift row when a `[keymap]` table omits it.
const fn default_shift_target() -> ModTarget {
    ModTarget::Shift
}

/// Per-modifier mapping plus whole-chord bindings for host key chords
/// sent to the guest (the CLI `key` command; bindings do not affect the
/// guest-setup typer).
///
/// Preset semantics: choosing a preset in the UI sets only the four
/// modifier rows and preserves `bindings`; a preset *label* (Raw/Mac,
/// see [`KeymapConfig::preset`]) additionally requires the binding list
/// to be empty, so a keymap with bindings reads as Custom even when its
/// modifiers match a preset exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct KeymapConfig {
    /// What `ctrl`/`control` becomes in the guest.
    #[serde(default = "default_ctrl_target")]
    pub ctrl: ModTarget,
    /// What `alt`/`option`/`opt` becomes in the guest.
    #[serde(default = "default_alt_target")]
    pub alt: ModTarget,
    /// What the Windows/Super key — and the `cmd`/`command`/`meta`/`win`
    /// spellings, which name the same physical key on a host keyboard —
    /// becomes in the guest.
    #[serde(rename = "super", default = "default_super_target")]
    pub super_key: ModTarget,
    /// What `shift` becomes in the guest (Shift by default; None drops it).
    #[serde(default = "default_shift_target")]
    pub shift: ModTarget,
    /// Whole-chord reassignments, first match wins. Empty by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<KeyBinding>,
}

impl Default for KeymapConfig {
    /// The raw preset: every modifier keeps its host meaning.
    fn default() -> Self {
        Self::raw()
    }
}

impl KeymapConfig {
    /// The raw preset: Ctrl→Ctrl, Alt→Alt, Super→Cmd, Shift→Shift, no
    /// bindings.
    #[must_use]
    pub const fn raw() -> Self {
        Self {
            ctrl: ModTarget::Ctrl,
            alt: ModTarget::Alt,
            super_key: ModTarget::Meta,
            shift: ModTarget::Shift,
            bindings: Vec::new(),
        }
    }

    /// The macOS-shortcuts preset: Ctrl→Cmd, Alt→Option, Super→Cmd,
    /// Shift→Shift, no bindings, so a Windows host's `ctrl+c` copies in
    /// the guest.
    #[must_use]
    pub const fn macos() -> Self {
        Self {
            ctrl: ModTarget::Meta,
            alt: ModTarget::Alt,
            super_key: ModTarget::Meta,
            shift: ModTarget::Shift,
            bindings: Vec::new(),
        }
    }

    /// Whether this is the raw preset with no bindings (the serde skip
    /// test: a default keymap writes nothing into `vm.toml`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.bindings.is_empty()
            && matches!(
                (self.ctrl, self.alt, self.super_key, self.shift),
                (
                    ModTarget::Ctrl,
                    ModTarget::Alt,
                    ModTarget::Meta,
                    ModTarget::Shift
                )
            )
    }

    /// Whether the modifiers are exactly the macOS-shortcuts preset and
    /// no bindings are present.
    #[must_use]
    pub fn is_macos(&self) -> bool {
        self.bindings.is_empty()
            && matches!(
                (self.ctrl, self.alt, self.super_key, self.shift),
                (
                    ModTarget::Meta,
                    ModTarget::Alt,
                    ModTarget::Meta,
                    ModTarget::Shift
                )
            )
    }

    /// The preset this configuration currently equals, for the settings
    /// UI: Raw or Mac only when the modifiers match that preset *and*
    /// the binding list is empty; anything else is Custom.
    #[must_use]
    pub fn preset(&self) -> KeymapPreset {
        if self.is_default() {
            KeymapPreset::Raw
        } else if self.is_macos() {
            KeymapPreset::Mac
        } else {
            KeymapPreset::Custom
        }
    }

    /// The preset named by a CLI `--keymap` value (`raw` or `mac`).
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::UnknownVariant`] for any other spelling.
    pub fn from_preset_name(value: &str) -> Result<Self, ContractError> {
        // The flag is user-typed, so it forgives case and padding; the serde
        // spellings inside `vm.toml` stay exact.
        match value.trim().to_ascii_lowercase().as_str() {
            "raw" => Ok(Self::raw()),
            "mac" => Ok(Self::macos()),
            _ => Err(ContractError::UnknownVariant {
                field: "keymap",
                value: value.to_owned(),
            }),
        }
    }
}

impl GraphicsMode {
    /// The `--graphics` value `reims-ctl create` understands for this mode.
    ///
    /// `Lavapipe` has no such value: it is a launcher-side diagnostic render
    /// (driver isolation for the `--check` path), so registration leaves the
    /// tool's default graphics in place and returns `None`.
    #[must_use]
    pub fn ctl_value(self) -> Option<&'static str> {
        match self {
            Self::Reims => Some("reims-vgpu"),
            Self::SvgaSafe => Some("vmware-svga"),
            Self::Lavapipe => None,
        }
    }

    /// Whether the window aspect-ratio lock applies to this mode. The lock is
    /// a property of the accelerated display device; the safe-mode device
    /// stretches freely, so asking for a lock there would be a silent no-op.
    #[must_use]
    pub fn supports_aspect_lock(self) -> bool {
        matches!(self, Self::Reims)
    }
}

/// One named shared folder exposed to the guest over WebDAV in addition to
/// the default `share` folder.
///
/// `path` is relative to the portable root (the folder may move between
/// machines), must stay inside it, and is validated as a safe relative path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SharedFolder {
    /// Stable identifier used in the guest mount URL (`/davf/<id>/…`).
    pub id: String,
    /// Host directory relative to the portable root, e.g. `shared/docs`.
    pub path: String,
    /// Whether the guest may write into the folder; read-only folders reject
    /// PUT/DELETE/MKCOL at the bridge.
    #[serde(default = "default_true")]
    pub writable: bool,
}

fn default_true() -> bool {
    true
}

impl Validate for SharedFolder {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(
            is_safe_name(&self.id) && self.id != "share",
            "shared_folders.id",
            "must be a safe name other than the reserved default share",
        )?;
        ContractError::require(
            is_safe_relative_path(&self.path),
            "shared_folders.path",
            "must be a relative path inside the portable folder",
        )?;
        Ok(())
    }
}

/// Virtual machine configuration stored in `vm.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct VmConfig {
    /// Schema version of this file.
    pub schema_version: u32,
    /// VM folder name.
    pub name: String,
    /// Guest RAM in MiB.
    pub ram_mib: u64,
    /// Guest vCPU count; QEMU always receives `threads=1`.
    pub vcpus: u32,
    /// System disk controller.
    pub disk_bus: DiskBus,
    /// Whether the installer image is attached at `ide.1`.
    pub installer_attached: bool,
    /// Graphics adapter mode.
    pub graphics: GraphicsMode,
    /// Whether `virtio-sound-pci` is present.
    pub audio: bool,
    /// Whether verbose boot (`-v`) is enabled.
    pub verbose: bool,
    /// Guest screen resolution.
    pub resolution: Resolution,
    /// Guest pixel density.
    pub hidpi: HiDpi,
    /// Guest MAC address.
    pub mac: String,
    /// USB devices for hotplug-capable passthrough.
    pub usb_devices: Vec<UsbDevice>,
    /// Host ports forwarded into the guest over user networking ([`GuestForward`]).
    /// Empty leaves the command line unchanged, as a `vm.toml` written before forwards
    /// existed reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<GuestForward>,
    /// Type the guest-tools bootstrap into the guest at its first start of the
    /// installed system (over QMP, once per boot, until the agent answers), instead
    /// of leaving it to a manual copy-paste. Off by default: typing drives the
    /// guest's keyboard, so it is never done unasked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_guest_setup: bool,
    /// How host key chords map onto guest keycodes for the CLI `key` command
    /// ([`KeymapConfig`]). The default — and what a `vm.toml` written before
    /// this field existed reads — is the raw mapping; the macOS preset maps
    /// the host's Ctrl onto the guest's Cmd.
    #[serde(default, skip_serializing_if = "KeymapConfig::is_default")]
    pub keymap: KeymapConfig,
    /// Keep the guest window at the guest resolution's aspect ratio while it
    /// is resized. Only meaningful with the accelerated graphics mode
    /// ([`GraphicsMode::supports_aspect_lock`]); the launcher passes the
    /// engine's aspect-lock switch when set and additionally snaps the
    /// window back on hosts whose engine build lacks it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_aspect_ratio: bool,
    /// Resolve the guest resolution from the target display at every start
    /// instead of freezing the configured [`Resolution`] into the VM. The
    /// stored resolution stays as the fallback for headless starts and for
    /// hosts where no display can be enumerated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_resolution: bool,
    /// Name of the display `auto_resolution` should target (`None` follows
    /// the primary display). Ignored unless `auto_resolution` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_display: Option<String>,
    /// Start with the guest window borderless (no title bar or frame),
    /// restoring the normal window when the setting is turned off or the VM
    /// stops. The launcher applies this to the engine window at runtime; it
    /// never removes the ability to close or move the window by keyboard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub borderless: bool,
    /// Sync clipboard files and images in both directions, not only text.
    /// Off by default: file payloads are heavier than text and the guest
    /// must visibly receive them, so they are never enabled unasked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipboard_files: bool,
    /// Additional named shared folders beyond the default `share` folder
    /// ([`SharedFolder`]). Empty — including files written before this field
    /// existed — keeps the single-folder behaviour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_folders: Vec<SharedFolder>,
    /// `OpenCore` `ScanPolicy`: `983811` during install, `983299` afterwards.
    pub scan_policy: u32,
}

impl VmConfig {
    /// Returns the default configuration of a new macOS VM.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema_version: VM_SCHEMA_VERSION,
            name: name.into(),
            ram_mib: 8192,
            vcpus: 4,
            disk_bus: DiskBus::Nvme,
            installer_attached: true,
            graphics: GraphicsMode::Reims,
            audio: true,
            verbose: false,
            resolution: Resolution::default(),
            hidpi: HiDpi::OneX,
            mac: String::from("52:54:00:11:22:33"),
            usb_devices: Vec::new(),
            forwards: Vec::new(),
            auto_guest_setup: false,
            keymap: KeymapConfig::default(),
            lock_aspect_ratio: false,
            auto_resolution: false,
            target_display: None,
            borderless: false,
            clipboard_files: false,
            shared_folders: Vec::new(),
            scan_policy: SCAN_POLICY_INSTALL,
        }
    }
}

impl Validate for VmConfig {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, VM_SCHEMA_VERSION, "schema_version")?;
        ContractError::require_name("name", &self.name, "unsafe folder name")?;
        ContractError::require(
            RAM_MIB_RANGE.contains(&self.ram_mib),
            "ram_mib",
            format!(
                "expected {}..={} MiB",
                RAM_MIB_RANGE.start(),
                RAM_MIB_RANGE.end()
            ),
        )?;
        ContractError::require(
            VCPU_RANGE.contains(&self.vcpus),
            "vcpus",
            format!("expected {}..={}", VCPU_RANGE.start(), VCPU_RANGE.end()),
        )?;
        ContractError::require(
            is_mac_address(&self.mac),
            "mac",
            "expected six hex byte pairs",
        )?;
        ContractError::require(
            RESOLUTION_WIDTH_RANGE.contains(&self.resolution.width)
                && RESOLUTION_HEIGHT_RANGE.contains(&self.resolution.height),
            "resolution",
            "resolution out of range",
        )?;
        ContractError::require(
            !matches!(self.graphics, GraphicsMode::SvgaSafe)
                || (self.resolution.width <= 1920 && self.resolution.height <= 1080),
            "resolution",
            "Safe Mode is capped at 1920x1080",
        )?;
        ContractError::require(
            matches!(self.scan_policy, SCAN_POLICY_INSTALL | SCAN_POLICY_RUNTIME),
            "scan_policy",
            format!("expected {SCAN_POLICY_INSTALL} or {SCAN_POLICY_RUNTIME}"),
        )?;
        for device in &self.usb_devices {
            device.validate()?;
        }
        for (index, forward) in self.forwards.iter().enumerate() {
            forward.validate()?;
            let duplicate = self.forwards[..index].iter().any(|other| {
                other.protocol == forward.protocol && other.host_port == forward.host_port
            });
            ContractError::require(
                !duplicate,
                "forwards",
                "one host port under one protocol may be forwarded only once",
            )?;
        }
        if let Some(target) = &self.target_display {
            ContractError::require(
                !target.trim().is_empty()
                    && target.len() <= 255
                    && !target.chars().any(char::is_control),
                "target_display",
                "must be a display name or omitted",
            )?;
        }
        for (index, folder) in self.shared_folders.iter().enumerate() {
            folder.validate()?;
            let duplicate = self.shared_folders[..index]
                .iter()
                .any(|other| other.id == folder.id);
            ContractError::require(
                !duplicate,
                "shared_folders.id",
                "one folder id may be mounted only once",
            )?;
        }
        Ok(())
    }
}

/// Resolves the effective guest resolution for one start.
///
/// With `auto_resolution` off this is the stored resolution. With it on, an
/// enumerated target display wins; when no display can be enumerated (a
/// headless host) the stored resolution is the fallback, so the start never
/// depends on display probing succeeding. Safe-mode graphics are capped at
/// 1080p either way, matching the stored-config validation.
#[must_use]
pub fn effective_resolution(config: &VmConfig, auto: Option<(u32, u32)>) -> Resolution {
    let resolved = if config.auto_resolution {
        auto.filter(|size| size.0 > 0 && size.1 > 0)
            .map_or(config.resolution, |(width, height)| Resolution {
                width,
                height,
            })
    } else {
        config.resolution
    };
    if config.graphics == GraphicsMode::SvgaSafe {
        return Resolution {
            width: resolved.width.min(1920),
            height: resolved.height.min(1080),
        };
    }
    resolved
}

/// SMBIOS identity stored in `smbios.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SmbiosConfig {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Mac model reported to the guest.
    pub model: String,
    /// Serial number reported to the guest.
    pub serial: String,
    /// Board-ID used by the Apple recovery client.
    pub board_id: String,
}

impl SmbiosConfig {
    /// Returns the default identity, an iMac20,1.
    pub fn new() -> Self {
        Self {
            schema_version: SMBIOS_SCHEMA_VERSION,
            model: String::from("iMac20,1"),
            serial: String::new(),
            board_id: String::new(),
        }
    }
}

impl Default for SmbiosConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl Validate for SmbiosConfig {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, SMBIOS_SCHEMA_VERSION, "schema_version")?;
        ContractError::require(
            !self.model.is_empty() && !self.serial.is_empty() && !self.board_id.is_empty(),
            "smbios",
            "model, serial and board_id must not be empty",
        )?;
        Ok(())
    }
}

/// CPU vendor reported by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuVendor {
    /// Intel.
    Intel,
    /// AMD.
    Amd,
}

/// Hardware backend used by the VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VmBackend {
    /// Windows Hypervisor Platform.
    Whpx,
    /// Kernel-based Virtual Machine.
    KVM,
}

/// Host-specific probe results cached in `host_profiles/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct HostProfile {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Fingerprint of the host hardware and OS.
    pub fingerprint: String,
    /// Host operating system.
    pub os: HostOs,
    /// CPU vendor.
    pub cpu_vendor: CpuVendor,
    /// Backend available on this host.
    pub backend: VmBackend,
    /// Selected GPU vendor ID.
    pub gpu_vid: String,
    /// Selected GPU device ID.
    pub gpu_did: String,
    /// Video decoder reported by the host.
    pub decoder: String,
    /// Whether the probe finished successfully.
    pub probe_done: bool,
}

impl Validate for HostProfile {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            HOST_PROFILE_SCHEMA_VERSION,
            "schema_version",
        )?;
        ContractError::require_name("fingerprint", &self.fingerprint, "unsafe name")?;
        ContractError::require(
            is_hex_id(&self.gpu_vid, 4) && is_hex_id(&self.gpu_did, 4),
            "gpu_vid",
            "GPU identifiers must be four hex digits",
        )?;
        ContractError::require(
            self.probe_done,
            "probe_done",
            "an incomplete profile must not be cached",
        )?;
        Ok(())
    }
}

/// How strongly a crash signature should be presented to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Informational note.
    Info,
    /// Recoverable problem with a workaround.
    Warning,
    /// Fatal failure that stops the VM.
    Critical,
}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Info => formatter.write_str("info"),
            Self::Warning => formatter.write_str("warning"),
            Self::Critical => formatter.write_str("critical"),
        }
    }
}

/// One entry of the external crash-signature dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct CrashSignature {
    /// Stable identifier, for example `vk_device_lost`.
    pub id: String,
    /// Regular expression matched against an engine log line.
    pub pattern: String,
    /// Advice shown to the user.
    pub advice: String,
    /// Presentation severity.
    pub severity: Severity,
}

impl Validate for CrashSignature {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require_name("id", &self.id, "unsafe identifier")?;
        ContractError::require(!self.advice.is_empty(), "advice", "must not be empty")?;
        Regex::new(&self.pattern).map_err(|source| ContractError::Pattern {
            id: self.id.clone(),
            source,
        })?;
        Ok(())
    }
}

/// Crash-signature dictionary published next to `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SignatureCatalog {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Signatures ordered by specificity.
    pub signatures: Vec<CrashSignature>,
}

impl Validate for SignatureCatalog {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            SIGNATURES_SCHEMA_VERSION,
            "schema_version",
        )?;
        let mut seen = std::collections::BTreeSet::new();
        for signature in &self.signatures {
            signature.validate()?;
            if !seen.insert(&signature.id) {
                return Err(ContractError::Duplicate {
                    field: "signature.id",
                    value: signature.id.clone(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::contracts::CrashSignature;
    use crate::contracts::ForwardBind;
    use crate::contracts::ForwardProtocol;
    use crate::contracts::GraphicsMode;
    use crate::contracts::GuestForward;
    use crate::contracts::INDEX_SCHEMA_VERSION;
    use crate::contracts::MANIFEST_SCHEMA_VERSION;
    use crate::contracts::RAM_MIB_RANGE;
    use crate::contracts::RESOLUTION_HEIGHT_RANGE;
    use crate::contracts::RESOLUTION_WIDTH_RANGE;
    use crate::contracts::Resolution;
    use crate::contracts::SCAN_POLICY_RUNTIME;
    use crate::contracts::SIGNATURES_SCHEMA_VERSION;
    use crate::contracts::Severity;
    use crate::contracts::VCPU_RANGE;
    use crate::contracts::Validate;
    use crate::contracts::is_mac_address;
    use crate::contracts::is_safe_name;
    use crate::contracts::is_safe_relative_path;
    use crate::prelude::Channel;
    use crate::prelude::ContractError;
    use crate::prelude::EngineIndex;
    use crate::prelude::EngineManifest;
    use crate::prelude::EngineRelease;
    use crate::prelude::HostOs;
    use crate::prelude::Settings;
    use crate::prelude::SignatureCatalog;
    use crate::prelude::VmConfig;
    use crate::prelude::is_sha256;
    use crate::prelude::parse_json;
    use crate::prelude::parse_toml;
    use std::collections::BTreeMap;
    use std::path::Path;

    use proptest::prelude::*;

    fn sha(letter: char) -> String {
        letter.to_string().repeat(64)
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
    fn vm_config_rejects_out_of_range_values() {
        fn with(mutate: impl FnOnce(&mut VmConfig)) -> VmConfig {
            let mut config = VmConfig::new("macos-tahoe");
            mutate(&mut config);
            config
        }

        let cases = [
            (
                "ram_mib",
                with(|config| config.ram_mib = RAM_MIB_RANGE.start() - 1),
            ),
            (
                "vcpus",
                with(|config| config.vcpus = VCPU_RANGE.start() - 1),
            ),
            (
                "resolution",
                with(|config| config.resolution.height = RESOLUTION_HEIGHT_RANGE.start() - 1),
            ),
            (
                "mac",
                with(|config| config.mac = String::from("52:54:00:11:22")),
            ),
            (
                "scan_policy",
                with(|config| config.scan_policy = SCAN_POLICY_RUNTIME + 1),
            ),
        ];
        for (expected, config) in cases {
            match config.validate() {
                Err(ContractError::Invalid { field, .. }) => assert_eq!(field, expected),
                other => panic!("expected Invalid {{ field: {expected:?} }}, got {other:?}"),
            }
        }
    }

    #[test]
    fn vm_config_round_trips_through_toml() {
        let config = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&config).expect("serialize vm config");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
    }

    /// A keymap a VM was given is saved and read back under its
    /// `[keymap]` table; the default keymap writes nothing, and a
    /// `vm.toml` predating the field reads as the raw preset.
    #[test]
    fn vm_config_keymap_round_trips_and_defaults() {
        use crate::contracts::{KeymapConfig, KeymapPreset, ModTarget};

        let mut config = VmConfig::new("macos-tahoe");
        config.keymap = KeymapConfig::macos();
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("keymap"), "{raw}");
        assert!(raw.contains("ctrl = \"meta\""), "{raw}");
        assert!(raw.contains("super = \"meta\""), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
        assert!(parsed.keymap.is_macos());
        assert_eq!(parsed.keymap.preset(), KeymapPreset::Mac);

        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("keymap"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.keymap, KeymapConfig::default());
        assert_eq!(parsed.keymap.preset(), KeymapPreset::Raw);

        let mut custom = KeymapConfig::raw();
        custom.alt = ModTarget::Ctrl;
        assert_eq!(custom.preset(), KeymapPreset::Custom);
        assert_eq!(
            KeymapConfig::from_preset_name(" MAC ").expect("preset name"),
            KeymapConfig::macos()
        );
        assert!(KeymapConfig::from_preset_name("bogus").is_err());
    }

    #[test]
    fn vm_config_display_and_share_fields_default_and_round_trip() {
        use crate::contracts::{GraphicsMode, SharedFolder, effective_resolution};

        // A config written before these fields existed reads with every
        // opt-in off, and serializes back without naming them.
        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        for absent in [
            "lock_aspect_ratio",
            "auto_resolution",
            "target_display",
            "borderless",
            "clipboard_files",
            "shared_folders",
        ] {
            assert!(!raw.contains(absent), "{absent} leaked into {raw}");
        }
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, plain);

        let mut config = VmConfig::new("macos-tahoe");
        config.lock_aspect_ratio = true;
        config.auto_resolution = true;
        config.target_display = Some(String::from("\\\\.\\DISPLAY2"));
        config.borderless = true;
        config.clipboard_files = true;
        config.shared_folders = vec![SharedFolder {
            id: String::from("docs"),
            path: String::from("shared/docs"),
            writable: false,
        }];
        config.validate().expect("valid display/share config");
        let raw = toml::to_string(&config).expect("serialize vm config");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);

        // The reserved default mount and escaping paths are refused.
        let mut bad = config.clone();
        bad.shared_folders[0].id = String::from("share");
        assert!(bad.validate().is_err());
        bad.shared_folders[0].id = String::from("docs");
        bad.shared_folders[0].path = String::from("../outside");
        assert!(bad.validate().is_err());
        bad.shared_folders[0].path = String::from("C:/abs");
        assert!(bad.validate().is_err());
        bad.shared_folders.push(SharedFolder {
            id: String::from("docs"),
            path: String::from("shared/other"),
            writable: true,
        });
        bad.shared_folders[0].path = String::from("shared/docs");
        assert!(bad.validate().is_err());

        // Effective resolution: stored unless auto-sized, capped in safe mode.
        assert_eq!(
            effective_resolution(&plain, Some((3840, 2160))),
            plain.resolution
        );
        assert_eq!(
            effective_resolution(&config, Some((3840, 2160))),
            Resolution {
                width: 3840,
                height: 2160
            }
        );
        assert_eq!(effective_resolution(&config, None), config.resolution);
        let mut safe = config.clone();
        safe.graphics = GraphicsMode::SvgaSafe;
        assert_eq!(
            effective_resolution(&safe, Some((3840, 2160))),
            Resolution {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(GraphicsMode::SvgaSafe.ctl_value(), Some("vmware-svga"));
        assert_eq!(GraphicsMode::Reims.ctl_value(), Some("reims-vgpu"));
        assert_eq!(GraphicsMode::Lavapipe.ctl_value(), None);
        assert!(GraphicsMode::Reims.supports_aspect_lock());
        assert!(!GraphicsMode::SvgaSafe.supports_aspect_lock());
    }

    /// Shift targets and whole-chord bindings round-trip; a `[keymap]`
    /// table carrying only bindings loads with every modifier row at its
    /// raw default, and a bindings-carrying macOS keymap reads Custom.
    #[test]
    fn vm_config_keymap_bindings_and_shift_round_trip() {
        use crate::contracts::{KeyBinding, KeymapConfig, KeymapPreset, ModTarget};

        let mut config = VmConfig::new("macos-tahoe");
        config.keymap = KeymapConfig {
            shift: ModTarget::None,
            bindings: vec![KeyBinding {
                host: String::from("alt+space"),
                guest: String::from("cmd+space"),
            }],
            ..KeymapConfig::raw()
        };
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("shift = \"none\""), "{raw}");
        assert!(raw.contains("alt+space"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
        assert_eq!(parsed.keymap.preset(), KeymapPreset::Custom);

        let mut with_binding = KeymapConfig::macos();
        with_binding.bindings.push(KeyBinding {
            host: String::from("ctrl+w"),
            guest: String::from("cmd+w"),
        });
        assert!(!with_binding.is_macos());
        assert_eq!(with_binding.preset(), KeymapPreset::Custom);

        let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n\n\
             [keymap]\nshift = \"none\"\n\n\
             [[keymap.bindings]]\nhost = \"alt+tab\"\nguest = \"cmd+tab\"\n";
        let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.keymap.ctrl, ModTarget::Ctrl);
        assert_eq!(parsed.keymap.alt, ModTarget::Alt);
        assert_eq!(parsed.keymap.super_key, ModTarget::Meta);
        assert_eq!(parsed.keymap.shift, ModTarget::None);
        assert_eq!(parsed.keymap.bindings.len(), 1);
        assert_eq!(parsed.keymap.bindings[0].host, "alt+tab");
        assert_eq!(parsed.keymap.bindings[0].guest, "cmd+tab");
    }

    /// Forwards a VM was given are saved and read back, spell themselves as QEMU's
    /// `hostfwd`, and defaults ride along; a config without any saves none of them.
    #[test]
    fn vm_config_forwards_round_trip_and_spell_as_hostfwd() {
        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![
            GuestForward::ssh_loopback(),
            GuestForward::smb_lan(),
            GuestForward {
                guest_addr: Some(String::from("10.0.2.15")),
                ..GuestForward::screen_sharing_lan()
            },
        ];
        config.forwards[2].bind = ForwardBind::Loopback;
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("forwards"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
        let spellings: Vec<String> = config.forwards.iter().map(GuestForward::hostfwd).collect();
        assert_eq!(
            spellings,
            [
                "tcp:127.0.0.1:2222-:22",
                "tcp:0.0.0.0:1445-:445",
                "tcp:127.0.0.1:5900-10.0.2.15:5900",
            ]
        );

        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("forwards"), "{raw}");
    }

    /// A forward with a port of 0, a guest address that is no IPv4 address, and one
    /// host port under one protocol forwarded twice are refused; the same port under
    /// the other protocol is another forward.
    #[test]
    fn vm_config_refuses_bad_forwards() {
        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![GuestForward {
            host_port: 0,
            ..GuestForward::ssh_loopback()
        }];
        assert_invalid(config.validate(), "forwards.host_port", "must not be 0");

        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![GuestForward {
            guest_addr: Some(String::from("not-an-ip")),
            ..GuestForward::ssh_loopback()
        }];
        assert_invalid(
            config.validate(),
            "forwards.guest_addr",
            "expected an IPv4 address",
        );

        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![GuestForward::smb_lan(), GuestForward::smb_lan()];
        assert_invalid(
            config.validate(),
            "forwards",
            "one host port under one protocol may be forwarded only once",
        );

        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![
            GuestForward::smb_lan(),
            GuestForward {
                protocol: ForwardProtocol::Udp,
                guest_port: 1445,
                ..GuestForward::smb_lan()
            },
        ];
        config.validate().expect("tcp and udp may share a port");
    }

    #[test]
    fn catalog_round_trips_through_json() {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![CrashSignature {
                id: String::from("device_lost"),
                pattern: String::from("VK_DEVICE_LOST"),
                advice: String::from("Check the GPU driver."),
                severity: Severity::Critical,
            }],
        };
        let raw = serde_json::to_string(&catalog).expect("serialize catalog");
        let parsed: SignatureCatalog =
            parse_json(&raw, Path::new("signatures.json")).expect("parse catalog");
        assert_eq!(parsed, catalog);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let raw = r#"{"schema_version":1,"channel":"master","bridge_port":8080,"qmp_port":4444,"extra":true}"#;
        let result: Result<Settings, _> = serde_json::from_str(raw);
        assert!(result.is_err());
    }

    #[test]
    fn manifest_rejects_unsafe_rom_name() {
        let mut manifest = fixture_manifest();
        manifest.rom_filename = String::from("../escape.rom");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn manifest_requires_paired_va_api_fields() {
        let mut manifest = fixture_manifest();
        manifest.va_driver_name = Some(String::from("nvidia"));
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn index_rejects_duplicate_engine_ids() {
        let release = EngineRelease {
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            channel: Channel::Master,
            abi_version: 1,
            archive_sha256: sha('a'),
            archive_size: 1,
            url: String::from("https://example.invalid/engine.tar.zst"),
            supported_macos_range: String::from("26.4+"),
            changelog: None,
            built_at: None,
            source_revision: None,
            qemu_revision: None,
        };
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![release.clone(), release],
        };
        assert!(index.validate().is_err());
    }

    #[test]
    fn safe_mode_rejects_large_resolution() {
        let mut config = VmConfig::new("macos-tahoe");
        config.graphics = GraphicsMode::SvgaSafe;
        config.resolution = Resolution {
            width: 2560,
            height: 1440,
        };
        assert!(config.validate().is_err());
    }

    /// The named range constants must keep the wording users already saw.
    #[test]
    fn vm_config_reports_the_named_ranges() {
        let mut config = VmConfig::new("macos-tahoe");
        config.ram_mib = RAM_MIB_RANGE.end() + 1;
        assert_invalid(config.validate(), "ram_mib", "expected 2048..=262144 MiB");

        let mut config = VmConfig::new("macos-tahoe");
        config.vcpus = VCPU_RANGE.end() + 1;
        assert_invalid(config.validate(), "vcpus", "expected 1..=64");

        let mut config = VmConfig::new("macos-tahoe");
        config.scan_policy = 0;
        assert_invalid(
            config.validate(),
            "scan_policy",
            "expected 983811 or 983299",
        );

        let mut config = VmConfig::new("macos-tahoe");
        config.resolution = Resolution {
            width: RESOLUTION_WIDTH_RANGE.end() + 1,
            height: Resolution::default().height,
        };
        assert_invalid(config.validate(), "resolution", "resolution out of range");
    }

    #[test]
    fn catalog_rejects_invalid_regex() {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![CrashSignature {
                id: String::from("broken"),
                pattern: String::from("("),
                advice: String::from("unused"),
                severity: Severity::Info,
            }],
        };
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn require_reports_the_field_and_reason() {
        ContractError::require(true, "port", "unused").expect("true passes");
        match ContractError::require(false, "port", "must not be 0") {
            Err(ContractError::Invalid { field, reason }) => {
                assert_eq!(field, "port");
                assert_eq!(reason, "must not be 0");
            }
            other => panic!("expected an Invalid error, got {other:?}"),
        }
    }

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
    fn require_name_accepts_safe_components() {
        let longest = "a".repeat(255);
        for name in ["a", "macos-tahoe", "ReimsGraphics.rom", "ВМ-1", &longest] {
            ContractError::require_name("engine_id", name, "unsafe folder name")
                .unwrap_or_else(|error| panic!("{name:?} should be safe: {error}"));
        }
    }

    #[test]
    fn require_name_rejects_unsafe_components_and_reports_the_field() {
        let too_long = "a".repeat(256);
        let long_unicode = "я".repeat(128);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "a\0b",
            "bell\u{7}",
            "new\nline",
            too_long.as_str(),
            long_unicode.as_str(),
        ] {
            assert_invalid(
                ContractError::require_name("rom_filename", name, "unsafe folder name"),
                "rom_filename",
                "unsafe folder name",
            );
        }
    }

    #[test]
    fn require_port_accepts_every_non_zero_port() {
        for port in [1_u16, 80, 8080, u16::MAX] {
            ContractError::require_port("bridge_port", port).expect("non-zero port is valid");
        }
    }

    #[test]
    fn require_port_rejects_zero_and_reports_the_field() {
        assert_invalid(
            ContractError::require_port("qmp_port", 0),
            "qmp_port",
            "must not be 0",
        );
    }

    #[test]
    fn require_sha256_accepts_lowercase_and_uppercase_digests() {
        for digest in [sha('a'), sha('0'), sha('f'), sha('A'), sha('F')] {
            ContractError::require_sha256("archive_sha256", &digest, "must be a SHA256 digest")
                .unwrap_or_else(|error| panic!("{digest} should be a digest: {error}"));
        }
    }

    #[test]
    fn require_sha256_rejects_malformed_digests_and_reports_the_field() {
        let short = "a".repeat(63);
        let long = "a".repeat(65);
        let non_hex = format!("{}g", "a".repeat(63));
        let all_non_hex = "x".repeat(64);
        for digest in [
            "",
            short.as_str(),
            long.as_str(),
            non_hex.as_str(),
            all_non_hex.as_str(),
        ] {
            assert_invalid(
                ContractError::require_sha256("archive_sha256", digest, "must be a SHA256 digest"),
                "archive_sha256",
                "must be a SHA256 digest",
            );
        }
    }

    #[test]
    fn require_sha256_keeps_the_reason_of_the_call_site() {
        let path = "firmware/OVMF_CODE.fd";
        assert_invalid(
            ContractError::require_sha256(
                "files",
                "not-a-digest",
                format!("{path} has no SHA256 digest"),
            ),
            "files",
            "firmware/OVMF_CODE.fd has no SHA256 digest",
        );
    }

    #[test]
    fn safe_names_accept_ordinary_components() {
        let longest = "a".repeat(255);
        for name in [
            "a",
            "macos-tahoe",
            "ReimsGraphics.rom",
            "ВМ-1",
            "name.with.dots",
            longest.as_str(),
        ] {
            assert!(is_safe_name(name), "{name:?} should be safe");
        }
    }

    #[test]
    fn safe_names_reject_dangerous_components() {
        let too_long = "a".repeat(256);
        let long_unicode = "я".repeat(128);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "a\0b",
            "bell\u{7}",
            "new\nline",
            too_long.as_str(),
            long_unicode.as_str(),
        ] {
            assert!(!is_safe_name(name), "{name:?} should be unsafe");
        }
    }

    #[test]
    fn manifest_accepts_a_case_insensitive_rom_extension() {
        let mut manifest = fixture_manifest();
        manifest.rom_filename = String::from("ReimsGraphics.ROM");
        manifest.validate().expect("uppercase extension");
        manifest.rom_filename = String::from("ReimsGraphics.rom.exe");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn enumeration_parsing_uses_contract_errors() {
        assert_eq!("windows".parse::<HostOs>().expect("host"), HostOs::Windows);
        assert_eq!("linux".parse::<HostOs>().expect("host"), HostOs::Linux);
        assert_eq!(
            "patched".parse::<Channel>().expect("channel"),
            Channel::Patched
        );
        assert!(matches!(
            "macos".parse::<HostOs>(),
            Err(ContractError::UnknownVariant { field: "os", .. })
        ));
        assert!(matches!(
            "nightly".parse::<Channel>(),
            Err(ContractError::UnknownVariant {
                field: "channel",
                ..
            })
        ));
    }

    fn fixture_manifest() -> EngineManifest {
        EngineManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            abi_version: 1,
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            channel: Channel::Master,
            source_revision: String::from("abc"),
            qemu_revision: String::from("def"),
            rom_filename: String::from("ReimsGraphics.rom"),
            video_prop_name: Some(String::from("disable-video")),
            ovmf_code_size: 2_097_152,
            supported_macos_range: String::from("26.4+"),
            va_driver_name: None,
            va_drivers_relpath: None,
            files: BTreeMap::new(),
            guest_kexts: Vec::new(),
            capabilities: Vec::new(),
        }
    }

    #[test]
    fn manifest_capabilities_are_optional_and_validated() {
        let mut manifest = fixture_manifest();
        manifest.validate().expect("no capabilities is valid");
        manifest.capabilities = vec![String::from("vm-suspend")];
        manifest.validate().expect("vm-suspend is valid");
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(raw.contains("\"vm-suspend\""), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.capabilities, vec![String::from("vm-suspend")]);

        manifest.capabilities = vec![String::from("Not A Capability!")];
        assert!(manifest.validate().is_err());
    }

    proptest! {
        #[test]
        fn sha256_validator_accepts_hex_strings(value in "[0-9a-f]{64}") {
            prop_assert!(is_sha256(&value));
        }

        #[test]
        fn mac_addresses_round_trip(bytes in prop::array::uniform6(any::<u8>())) {
            let text = format!(
                "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
            );
            prop_assert!(is_mac_address(&text));
        }

        #[test]
        fn safe_names_are_single_normal_components(value in "[A-Za-z0-9_-]{1,255}") {
            prop_assert!(is_safe_name(&value));
            prop_assert!(value.len() <= 255);
            prop_assert!(value != "." && value != "..");
            prop_assert!(!value.starts_with('.'));
            prop_assert!(!value.chars().any(|c| matches!(c, '/' | '\\' | '\0')));
            prop_assert!(!value.chars().any(char::is_control));
            let components: Vec<_> = Path::new(&value).components().collect();
            prop_assert_eq!(components.len(), 1);
            prop_assert!(matches!(components[0], std::path::Component::Normal(_)));
            prop_assert!(!Path::new(&value).is_absolute());
        }

        #[test]
        fn safe_names_never_pass_separators_or_hidden_prefixes(
            body in ".*",
            separator in prop::sample::select(vec!['/', '\\', '\0', '\u{7}', '\n']),
        ) {
            let embedded = format!("a{body}{separator}b");
            prop_assert!(!is_safe_name(&embedded));
            let hidden = format!(".{body}");
            prop_assert!(!is_safe_name(&hidden));
        }

        #[test]
        fn safe_names_and_paths_property(body in ".*") {
            for value in ["", ".", "..", "./x", "a/../b", "a//b", "/x", "\\x", "C:\\x"] {
                prop_assert!(!is_safe_name(value));
                prop_assert!(!is_safe_relative_path(value));
            }
            for separator in ['/', '\\', '\0'] {
                let name = format!("a{body}{separator}b");
                prop_assert!(!is_safe_name(&name));
            }
            let nul_path = format!("a{body}\0b");
            prop_assert!(!is_safe_relative_path(&nul_path));
        }
    }
}
