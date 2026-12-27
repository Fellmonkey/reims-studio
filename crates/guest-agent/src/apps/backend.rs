//! App-jobs backend abstraction and filesystem/command paths.

use std::path::PathBuf;

use crate::apps::protocol::{JobOutcome, UserJob};

/// Paths and fixed executable locations the backend uses. Tests override
/// the roots with temporary directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendConfig {
    /// Guest user home directory (expanded).
    pub home: PathBuf,
    /// Shared-folder root (`~/ReimsShare`).
    pub share_root: PathBuf,
    /// System applications directory (`/Applications`).
    pub applications_dir: PathBuf,
    /// Per-user applications directory (`~/Applications`).
    pub user_applications_dir: PathBuf,
    /// Read-only system application roots listed/launched but never
    /// installed to or uninstalled from (`/System/Applications`,
    /// `/System/Applications/Utilities`, `/System/Cryptexes/App/System/Applications`).
    pub system_applications_dirs: Vec<PathBuf>,
    /// Data volume probed for free space and APFS trim (`/System/Volumes/Data`).
    pub data_volume: PathBuf,
    /// `hdiutil` path.
    pub hdiutil: String,
    /// `ditto` path.
    pub ditto: String,
    /// `xattr` path.
    pub xattr: String,
    /// `codesign` path.
    pub codesign: String,
    /// `lsregister` path.
    pub lsregister: String,
    /// `open` path.
    pub open: String,
    /// `df` path.
    pub df: String,
    /// `diskutil` path.
    pub diskutil: String,
    /// `plutil` path.
    pub plutil: String,
    /// Optional Command Line Tools `lipo` fallback path.
    pub lipo_fallback: String,
    /// `installer` path used by the root channel.
    pub installer: String,
    /// How long `launch` waits for a pid after the open request succeeds.
    pub launch_pid_wait_ms: u64,
}

impl BackendConfig {
    /// Production macOS layout for `home`.
    #[must_use]
    pub fn macos(home: impl Into<PathBuf>, share_root: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            user_applications_dir: home.join("Applications"),
            home,
            share_root: share_root.into(),
            applications_dir: PathBuf::from("/Applications"),
            system_applications_dirs: vec![
                PathBuf::from("/System/Applications"),
                PathBuf::from("/System/Applications/Utilities"),
                PathBuf::from("/System/Cryptexes/App/System/Applications"),
            ],
            data_volume: PathBuf::from("/System/Volumes/Data"),
            hdiutil: String::from("/usr/bin/hdiutil"),
            ditto: String::from("/usr/bin/ditto"),
            xattr: String::from("/usr/bin/xattr"),
            codesign: String::from("/usr/bin/codesign"),
            lsregister: String::from(
                "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
            ),
            open: String::from("/usr/bin/open"),
            df: String::from("/bin/df"),
            diskutil: String::from("/usr/sbin/diskutil"),
            plutil: String::from("/usr/bin/plutil"),
            lipo_fallback: String::from("/Library/Developer/CommandLineTools/usr/bin/lipo"),
            installer: String::from("/usr/sbin/installer"),
            launch_pid_wait_ms: 3_000,
        }
    }
}

/// Executes decoded user-channel jobs.
pub trait AppsBackend: Send + Sync {
    /// Executes one validated job and returns its outcome.
    fn execute(&self, job: &UserJob) -> JobOutcome;
}

/// Backend used on hosts without the macOS app backend (tests and
/// non-macOS builds): every job fails with `Unsupported`.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableBackend;

impl AppsBackend for UnavailableBackend {
    fn execute(&self, job: &UserJob) -> JobOutcome {
        JobOutcome::Failure(crate::apps::protocol::GuestError::unsupported(
            job.op_name(),
        ))
    }
}
