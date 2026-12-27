//! Core contracts and runtime primitives for Reims Studio.
//!
//! The launcher treats every on-disk file as a versioned contract. The engine
//! bundle supplies `manifest.json`; the release supplies `index.json`; the
//! user supplies `settings.toml` and `vm.toml`. Archive digests come from the
//! index and firmware is produced by the bundled `reims-util` at setup time.
//!
//! # Quick start
//!
//! ```no_run
//! use reims_core::contracts::{load_json, EngineManifest};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let manifest: EngineManifest = load_json(std::path::Path::new("manifest.json"))?;
//! println!("engine {} uses ABI {}", manifest.engine_id, manifest.abi_version);
//! # Ok(())
//! # }
//! ```

pub mod contracts;
pub mod error;
pub mod fsutil;
pub mod log;
pub mod sync;
pub mod units;

pub use error::IoError;

/// The types a launcher-side module normally needs in scope.
///
/// Importing through the facade keeps deep module paths an implementation
/// detail: moving `contracts::VmConfig` does not touch every call site.
pub mod prelude {
    pub use crate::contracts::IoError;
    pub use crate::contracts::{
        AutoInstallConfig, AutoInstallMode, Channel, ClipKind, ClipboardDirection, ClipboardLimits,
        ClipboardPolicy, ContractError, CpuVendor, DEFAULT_DOH_ENDPOINT, DEFAULT_GUEST_LANG,
        DEFAULT_POWER_IDLE_PAUSE_DELAY_SECS, DefaultViewMode, DiskBus, DiskCache, DiskKind,
        DisplayProfile, DnsConfig, DnsMode, EngineIndex, EngineManifest, EngineRelease,
        ForwardBind, ForwardProtocol, GraphicsMode, GuestForward, HEADLESS_MAX_RES_HEIGHT_RANGE,
        HEADLESS_MAX_RES_WIDTH_RANGE, HostArch, HostOs, HostProfile, KeyBinding, KeymapConfig,
        KeymapPreset, ModTarget, NetworkConfig, NetworkMode, POWER_HIBERNATE_AFTER_RANGE,
        POWER_IDLE_PAUSE_DELAY_RANGE, PowerConfig, ProvisionAppearance, ProvisionState, Resolution,
        ResolutionParseError, SHAPE_STEP_MAX, Settings, SharedFolder, SignatureCatalog,
        SmbiosConfig, StoredProvision, StreamView, Validate, VmConfig, effective_clipboard_policy,
        effective_dns_config, effective_headless_max_res, effective_network_config,
        effective_power_config, effective_resolution, is_raw_device_path, is_sha256, load_json,
        load_toml, nearest_shape, parse_json, parse_toml, reduced_ratio, resolution_setting,
        shape_step,
    };
    pub use crate::log::LogBuffer;
    pub use crate::sync::{lock_read_unpoisoned, lock_unpoisoned, lock_write_unpoisoned};
    pub use crate::units::{
        MONTH_ABBR, civil_from_days, days_from_civil, fnv1a, fnv1a_update, format_unix_utc,
        hex_lower, http_date, parse_http_date, size, split_unix, unix_now, utf16z_lossy,
    };
}
