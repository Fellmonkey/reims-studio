//! Engine bundle selection, verification and portable layout helpers.
//!
//! The manager never compiles an engine and never downloads installers: it
//! selects a release from `index.json`, verifies its SHA256 digest and unpacks
//! a CI-built `.tar.zst` archive into the portable folder. Firmware, `OpenCore`
//! and macOS installers are produced by the bundled `reims-util` at setup
//! time; this crate only checks the OVMF pair afterwards.

#![deny(missing_docs)]

mod manager;
mod opencore;
mod paths;
mod unpack;

pub use manager::{EngineError, select_release, sha256_bytes, sha256_file, verify_archive};
pub use opencore::check_ovmf_pair;
pub use paths::{
    DEFAULT_VM, Tool, bundle_ovmf_code, engine_dir, engine_dir_checked, is_valid_engine_id, tool,
    vm_dir,
};
pub use unpack::{unpack_tar_zst, unpack_verified_tar_zst};
