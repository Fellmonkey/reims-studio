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
pub mod crash;
pub mod error;
pub mod lock;
pub mod log;
pub mod qmp;
pub mod units;
