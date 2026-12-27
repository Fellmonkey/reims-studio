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

use std::ops::RangeInclusive;

pub mod engine;
pub mod io;
pub mod settings;
pub mod signatures;
pub mod vm;

pub use engine::{Channel, EngineIndex, EngineManifest, EngineRelease, HostArch, HostOs};
pub use io::{
    ContractError, IoError, MAX_FILE_NAME_BYTES, PNG_SIGNATURE, Validate, has_png_signature,
    has_windows_prefix, is_clipboard_name_char, is_mac_address, is_safe_name, is_sha256,
    is_valid_clipboard_name, load_json, load_toml, parse_json, parse_toml,
};
pub use settings::Settings;
pub use signatures::{CrashSignature, Severity, SignatureCatalog};
pub use vm::{
    AutoInstallConfig, AutoInstallMode, CLIPBOARD_FILES_BYTES_RANGE, CLIPBOARD_IMAGE_BYTES_RANGE,
    CLIPBOARD_TEXT_BYTES_RANGE, ClipKind, ClipboardDirection, ClipboardLimits, ClipboardPolicy,
    CpuVendor, DEFAULT_CLIPBOARD_FILES_BYTES, DEFAULT_CLIPBOARD_IMAGE_BYTES,
    DEFAULT_CLIPBOARD_TEXT_BYTES, DEFAULT_DOH_ENDPOINT, DEFAULT_GUEST_LANG,
    DEFAULT_POWER_IDLE_PAUSE_DELAY_SECS, DefaultViewMode, DiskBus, DiskCache, DiskKind,
    DisplayProfile, DnsConfig, DnsMode, ForwardBind, ForwardProtocol, GraphicsMode, GuestForward,
    HEADLESS_MAX_RES_HEIGHT_RANGE, HEADLESS_MAX_RES_WIDTH_RANGE, HiDpi, HostProfile, KeyBinding,
    KeymapConfig, KeymapPreset, ModTarget, NetworkConfig, NetworkMode, POWER_HIBERNATE_AFTER_RANGE,
    POWER_IDLE_PAUSE_DELAY_RANGE, PowerConfig, ProvisionAppearance, ProvisionState, Resolution,
    ResolutionParseError, SHAPE_STEP_MAX, SharedFolder, SmbiosConfig, StoredProvision, StreamView,
    UsbDevice, VmBackend, VmConfig, effective_clipboard_policy, effective_dns_config,
    effective_headless_max_res, effective_network_config, effective_power_config,
    effective_resolution, is_raw_device_path, nearest_shape, reduced_ratio, resolution_setting,
    shape_step,
};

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
/// System disk size range accepted in `vm.toml`, in GiB.
pub const DISK_SIZE_GIB_RANGE: RangeInclusive<u64> = 32..=16384;
/// vCPU range accepted in `vm.toml`.
pub const VCPU_RANGE: RangeInclusive<u32> = 1..=64;
/// Display width range accepted in `vm.toml`, in pixels.
pub const RESOLUTION_WIDTH_RANGE: RangeInclusive<u32> = 640..=7680;
/// Display height range accepted in `vm.toml`, in pixels.
pub const RESOLUTION_HEIGHT_RANGE: RangeInclusive<u32> = 480..=4320;
/// Display count range accepted in `vm.toml` (the device's top is 4).
pub const DISPLAYS_RANGE: RangeInclusive<u32> = 1..=4;
/// Default display count for a new VM.
pub const DEFAULT_DISPLAYS: u32 = 1;
/// `OpenCore` `ScanPolicy` used while macOS installs.
pub const SCAN_POLICY_INSTALL: u32 = 983_811;
/// `OpenCore` `ScanPolicy` used after installation.
pub const SCAN_POLICY_RUNTIME: u32 = 983_299;
/// Default guest RAM for a new VM, in MiB.
pub const DEFAULT_RAM_MIB: u32 = 8192;
/// Default system disk size for a new VM, in GiB.
pub const DEFAULT_DISK_SIZE_GIB: u64 = 128;
/// Default vCPU count for a new VM.
pub const DEFAULT_VCPUS: u32 = 4;
/// Address QEMU user networking (SLIRP) gives the host, as seen from the guest.
pub const SLIRP_GATEWAY: &str = "10.0.2.2";
/// Host alias of the management NIC's SLIRP subnet (`10.222.0.0/24`),
/// rendered in bridge/off modes where the main NIC is a TAP/bridge or
/// absent and this subnet is the only guest-to-host path.
pub const MGMT_GATEWAY: &str = "10.222.0.2";

/// Address the guest uses to reach the launcher's guest bridge: the main
/// SLIRP gateway under NAT, the management NIC's host alias under
/// bridge/off (the main SLIRP NIC does not exist there).
#[must_use]
pub fn bridge_host(mode: NetworkMode) -> &'static str {
    match mode {
        NetworkMode::Nat => SLIRP_GATEWAY,
        NetworkMode::Bridge | NetworkMode::Off => MGMT_GATEWAY,
    }
}
