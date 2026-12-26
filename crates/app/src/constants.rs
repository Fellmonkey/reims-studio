//! Fixed values the launcher and its host-facing scripts already treat as a
//! contract.
//!
//! One-off layout numbers stay next to their widget in [`crate::ui::tokens`];
//! everything here is either mirrored in a bundled file, shared by several
//! modules, or documented upstream.

use std::time::Duration;

/// Environment variable that relocates the portable folder.
pub(crate) const PORTABLE_DIR_ENV: &str = "REIMS_PORTABLE_DIR";

/// Environment variable naming the package manager that owns this build
/// (set by the Nix wrapper). The in-app updater refuses to overwrite such a
/// build and points at the package manager instead.
pub(crate) const PACKAGE_MANAGER_ENV: &str = "REIMS_PACKAGE_MANAGER";

/// Environment variable a wrapper sets to the path launch-at-login entries
/// should launch. The Nix FHS wrapper runs the store launcher inside
/// bubblewrap, so `current_exe` there is the inner binary, not the wrapper.
pub(crate) const LAUNCH_TARGET_ENV: &str = "REIMS_LAUNCH_TARGET";

/// Environment variable announcing the bundled `reims-util` to `reims-ctl`.
pub(crate) const CTL_UTIL_ENV: &str = "REIMS_CTL_UTIL";

/// Environment variable announcing the bundled QEMU to `reims-ctl`.
pub(crate) const CTL_QEMU_ENV: &str = "REIMS_CTL_QEMU";

/// Legacy spelling of [`CTL_QEMU_ENV`] that older bundles still read.
pub(crate) const CTL_QEMU_COMPAT_ENV: &str = "REIMS_CTL__QEMU";

/// Address QEMU user networking gives the host, as seen from the guest.
///
/// Verified against the bundled QEMU with `info network`: `net=10.0.2.0`,
/// so the guest reaches the host bridge at `10.0.2.2`.
pub(crate) use reims_core::contracts::bridge_host;

/// Default guest bridge port, mirrored in the bundled guest LaunchAgent.
pub(crate) const DEFAULT_BRIDGE_PORT: &str = "8080";

/// Default local QMP port.
pub(crate) const DEFAULT_QMP_PORT: &str = "4444";

/// `scan_policy` value owned by the launcher's OpenCore settings.
pub(crate) use reims_core::contracts::SCAN_POLICY_RUNTIME as SCAN_POLICY;

/// Timer that advances toast expiry and live progress.
pub(crate) const TICK: Duration = Duration::from_millis(250);

/// Timer that repaints the animated toast spinner (~60 fps).
pub(crate) const ANIMATION_TICK: Duration = Duration::from_millis(16);

/// How long a QMP port probe may take before QEMU counts as stopped.
pub(crate) const VM_STATUS_TIMEOUT: Duration = Duration::from_millis(400);

/// Grace period after a start before a missed liveness probe may stop the VM.
/// `reims-ctl` writes `qemu.pid` just before QEMU is ready, so a short grace
/// covers a slow spawn without hiding a crash for long.
pub(crate) const VM_LIVENESS_GRACE: Duration = Duration::from_secs(2);

/// Missed probes needed before the dashboard reports the VM as stopped.
pub(crate) const VM_LIVENESS_MISSES_TO_STOP: u8 = 2;

/// Release index download timeout.
pub(crate) const INDEX_TIMEOUT: Duration = Duration::from_secs(15);

/// Engine archive download timeout.
pub(crate) const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(300);

/// Lifetime of a toast that does not represent a running action.
pub(crate) const TOAST_LIFETIME: Duration = Duration::from_secs(5);
