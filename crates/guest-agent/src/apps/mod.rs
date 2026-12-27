//! Allowlisted app jobs executed in the guest Aqua session.
//!
//! The user-channel worker long-polls `/apps/poll` for allowlisted jobs
//! (`list_apps`, `launch`, `install`, `uninstall`, `raise_window`,
//! `resize_window`, `shrink_preflight`, `shrink`), runs them without
//! root through [`backend::CoreBackend`], and posts exactly one result
//! per job id. The root package helper shares the validation, result
//! encoding and Mach-O/plist modules ([`root`], [`protocol`], [`macho`],
//! [`plist`]).

pub mod backend;
pub mod cache;
pub mod core_backend;
pub mod exec;
pub mod macho;
pub mod ops_apps;
pub mod ops_disk;
pub mod ops_install;
pub mod platform;
pub mod plist;
pub mod protocol;
pub mod root;
pub mod staging;
pub mod worker;

#[cfg(target_os = "macos")]
mod mac;

use std::sync::Arc;

use crate::AgentConfig;
use crate::apps::backend::AppsBackend;

pub use backend::{AppsBackend as UserAppsBackend, BackendConfig as AppsBackendConfig};
pub use worker::{
    WorkerConfig, load_result_cache, process_job_body, run_worker_until,
    spawn_worker as spawn_apps_worker,
};

/// Builds the user-channel backend for this host. On macOS the real
/// backend runs with the user's home, share root and the AppKit/FFI
/// platform; other hosts get an unavailable backend for tests.
#[must_use]
pub fn system_backend(config: &AgentConfig) -> Arc<dyn AppsBackend> {
    #[cfg(target_os = "macos")]
    {
        let share_root = config.home_dir().join("ReimsShare");
        Arc::new(crate::apps::core_backend::CoreBackend::new(
            crate::apps::backend::BackendConfig::macos(config.home_dir(), share_root),
            crate::apps::platform::system_platform(),
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = config;
        Arc::new(crate::apps::backend::UnavailableBackend)
    }
}

/// Root-channel backend factory helper for the tools daemon.
#[must_use]
pub fn system_root_platform() -> Arc<dyn crate::apps::platform::Platform> {
    crate::apps::platform::system_platform()
}
