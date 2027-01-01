//! Host tuning that the upstream install scripts apply, surfaced as explicit
//! actions in the launcher. Elevation is unavoidable here: a GUI application
//! cannot write sysctl, udev rules or Windows optional features as a normal
//! user. Each action shows the exact command it runs.
//!
//! The shared model lives here; the per-OS fix builders live in the
//! `windows` and `linux` submodules.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use reims_core::prelude::HostOs;
use reims_platform::host_mutations::{HostMutations, MutationSpec};

mod linux;
mod windows;

#[cfg(test)]
mod tests;

// Compatibility path for existing `host_setup::no_console_window` callers;
// the definition lives in the `output` leaf so probe modules do not have
// to depend on this one for a process-spawn detail.
pub(crate) use crate::output::no_console_window;

#[cfg(any(target_os = "linux", test))]
pub(crate) use linux::validated_username;
#[cfg(not(target_os = "linux"))]
pub(crate) use windows::ensure_tap_bridged;
pub(crate) use windows::extract_tap_driver;

/// Bundled reims-util expects an MSYS2-style environment: it reads `$HOME`
/// and `$XDG_CACHE_HOME` for its pinned-asset cache. A GUI launch on Windows
/// has neither, so point every bundled tool at the portable folder.
pub(crate) fn set_portable_env(command: &mut Command, root: &Path) {
    command
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"));
    no_console_window(command);
}

/// One host-side fix, computed from the current machine state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFix {
    /// Doctor finding this fix belongs to.
    pub code: &'static str,
    /// Short name shown in the UI (English; the UI re-renders it from
    /// `code`/`variant`/`params` when a translation exists).
    pub title: String,
    /// Why the fix matters, and what happens after it.
    pub detail: String,
    /// Detail sub-variant (the WHPX fix reads differently once enabled),
    /// or empty when code alone identifies the text.
    pub variant: &'static str,
    /// Interpolation values for the localized detail rendering.
    pub params: Vec<(String, String)>,
    /// Command run with elevated privileges.
    pub command: String,
    /// Host mutation owning this fix's apply/remove manifest entry.
    /// `None` for manual-guidance rows and the one-shot restart command.
    pub(crate) mutation: Option<MutationSpec>,
    /// Whether the desired state is already present.
    pub done: bool,
    /// Whether a restart is needed after the command succeeds.
    pub restart: bool,
}

/// Every code a [`HostFix`] can carry, for the help-entry ratchet:
/// `fixes` per OS plus the restart action. A new fix code must add its
/// `ui::help` entry (and its Fluent keys) here deliberately.
#[cfg(test)]
pub(crate) const FIX_CODES: &[&str] = &[
    "whpx",
    "hyperv_hypervisor",
    "tap-windows",
    "udmabuf",
    "udmabuf.list_limit",
    "kvm",
    "vm.max_map_count",
    "lru_gen min_ttl_ms",
    "kvm_ignore_msrs",
    "usb",
    "raw-disks",
    "bridge-prepare",
    "restart",
];

/// Host fixes for this OS, in the order the upstream scripts handle them.
/// `root` is the portable root (the TAP-Windows fix stages its
/// bundled driver files under it at apply time).
pub fn fixes(os: HostOs, memory_mib: u64, root: &Path) -> Vec<HostFix> {
    match os {
        HostOs::Windows => {
            let (hypervisor_platform, hyperv_hypervisor) = windows::windows_feature_states();
            vec![
                windows::whpx_fix(hypervisor_platform == Some(1)),
                windows::hyperv_hypervisor_fix(hyperv_hypervisor == Some(1)),
                windows::tap_fix(root, windows::tap_done()),
            ]
        }
        HostOs::Linux => linux::linux_fixes(memory_mib),
        #[allow(unreachable_patterns, reason = "future host operating systems")]
        _ => Vec::new(),
    }
}

/// Restarts the host after a fix that needs it. Windows asks for elevation
/// again: a restart must never happen silently.
///
/// # Errors
///
/// Returns the elevated command's failure text when the privilege prompt is
/// dismissed or the restart cannot be scheduled.
pub fn restart_host(os: HostOs) -> Result<(), String> {
    let command = if os == HostOs::Windows {
        String::from(
            "Start-Process shutdown.exe -Verb RunAs -ArgumentList '/r','/t','10','/c','Reims Studio: applying host settings' | Out-Null",
        )
    } else {
        String::from("reboot")
    };
    let fix = HostFix {
        code: "restart",
        title: String::from("Restart PC"),
        detail: String::from("Restart so the new host settings take effect."),
        variant: "",
        params: Vec::new(),
        command,
        mutation: None,
        done: false,
        restart: false,
    };
    apply_direct(os, &fix).map(|_| ())
}

/// Runs one fix, asking the desktop's privilege helper for elevation.
///
/// # Errors
///
/// Returns the failure text when the helper cannot start, the user cancels the
/// prompt, or the command exits unsuccessfully.
pub fn apply(os: HostOs, fix: &HostFix, root: &Path) -> Result<String, String> {
    if fix.mutation.is_some() {
        return apply_with(&HostMutations::new(root), fix);
    }
    apply_direct(os, fix)
}

/// Applies a fix through an existing host-mutation integration.
///
/// # Errors
///
/// Returns the failure text when the fix is manual guidance without a mutation
/// specification, or when the host-mutation layer fails to apply it.
pub(crate) fn apply_with(integration: &HostMutations, fix: &HostFix) -> Result<String, String> {
    validate_fix(fix)?;
    if fix.done {
        return Ok(String::from("Already applied."));
    }
    let Some(spec) = fix.mutation.as_ref() else {
        return Err(format!("{} has no host mutation specification.", fix.title));
    };
    integration
        .apply(spec)
        .map(|_| String::new())
        .map_err(|error| format!("{} failed: {error}", fix.title))
}

fn validate_fix(fix: &HostFix) -> Result<(), String> {
    if fix.command.is_empty() {
        return Err(format!(
            "{} has no automated command; follow the manual step shown.",
            fix.title
        ));
    }
    Ok(())
}

fn apply_direct(os: HostOs, fix: &HostFix) -> Result<String, String> {
    validate_fix(fix)?;
    if fix.done {
        return Ok(String::from("Already applied."));
    }
    run_direct(os, fix)
}

fn run_direct(os: HostOs, fix: &HostFix) -> Result<String, String> {
    let output = if os == HostOs::Windows {
        // Bounded like every other spawn: the budget is generous
        // (300 s) because the elevated child waits on the user's UAC
        // answer and feature installs (DISM) run inside it — an expiry
        // here means the prompt sat unanswered, not a wedged tool.
        // `run_bounded_output` carries the no-console-window flag.
        reims_platform::run_bounded_output(
            "powershell.exe",
            &["-NoProfile", "-Command", &fix.command],
            Duration::from_secs(300),
        )
        .ok_or_else(|| {
            format!(
                "cannot start {}: the elevated prompt timed out after 300 seconds",
                fix.title
            )
        })?
    } else {
        // pkexec shows a graphical prompt; `sudo` without one cannot work
        // from a GUI process. Fall back only for environments with askpass.
        // The elevated shell runs as root: `pkexec` sets `USER=root` and
        // exposes the invoking uid as `$PKEXEC_UID`, so a fix command must
        // never rely on `$USER` under elevation (the kvm fix resolves
        // `$PKEXEC_UID` first, with the pre-elevation name as fallback).
        let helper = reims_platform::elevation_helper();
        // Bounded like the Windows branch: the budget is generous
        // (300 s) because the elevated child waits on the user's
        // pkexec answer; an unbounded `Command::output` here could
        // hang the fix worker forever on a wedged helper.
        reims_platform::run_bounded_output(
            helper,
            &["sh", "-c", &fix.command],
            Duration::from_secs(300),
        )
        .ok_or_else(|| {
            format!(
                "cannot start {}: the elevated prompt timed out after 300 seconds",
                fix.title
            )
        })?
    };
    if output.status.success() {
        Ok(crate::output::stdout(&output))
    } else {
        Err(format!(
            "{} failed: {}",
            fix.title,
            crate::output::detail(&output)
        ))
    }
}
