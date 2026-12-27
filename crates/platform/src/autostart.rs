//! Launch-at-login registration for the portable launcher.
//!
//! The entry always starts the app with `--background`, so the window opens
//! hidden behind the tray icon:
//!
//! - Windows: a `ReimsStudio.lnk` shortcut in the per-user Startup folder
//!   (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup`), created
//!   through `WScript.Shell` by a bounded PowerShell invocation. The HKCU
//!   `Run` key is deliberately not used: a shortcut file under the user
//!   profile keeps the portable promise (visible, deletable, no registry
//!   footprint).
//! - Linux: `reims-studio.desktop` under `$XDG_CONFIG_HOME/autostart`
//!   (fallback `~/.config/autostart`), written atomically through
//!   `reims_core::fsutil::write_atomic`. The `Exec` line follows the shipped
//!   template with an absolute, quoted executable path.
//! - Other platforms: unsupported; [`apply_autostart`] errors so the
//!   settings toggle can say so instead of lying.
//!
//! This module is the public settings entry point; the mutation itself lives
//! in [`crate::host_mutations`], which records ownership and supports
//! verification and cleanup.

use std::path::Path;

use crate::host_mutations::{HostMutations, MutationSpec};

/// Applies the launch-at-login state through the host-mutation layer rooted
/// at `root`: `enabled` writes/refreshes the entry for `exe` (working
/// directory `workdir`) and records it in the manifest, otherwise a recorded
/// entry is removed and a legacy unrecorded entry is cleaned up.
///
/// Re-applying the enabled state refreshes a stale entry, so app launch
/// self-heals a stale executable path idempotently.
///
/// # Errors
///
/// Returns a human-readable failure (unsupported platform, missing
/// `%APPDATA%`/`$HOME`, a relative executable, a failed write or a failed
/// PowerShell run, or a corrupt manifest); the caller surfaces it in the
/// status line and reverts its toggle.
pub fn apply_autostart(
    enabled: bool,
    exe: &Path,
    workdir: &Path,
    root: &Path,
) -> Result<(), String> {
    let spec = MutationSpec::Autostart {
        exe: exe.to_path_buf(),
        workdir: workdir.to_path_buf(),
    };
    let layer = HostMutations::new(root);
    let result = if enabled {
        layer.apply(&spec)
    } else {
        layer.remove(&spec)
    };
    result.map(|_| ()).map_err(|error| error.to_string())
}
