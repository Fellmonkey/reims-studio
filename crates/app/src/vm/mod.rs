//! Virtual-machine lifecycle: configuration, creation, provisioning, start and resume.
//!
//! Split by concern into submodules (settings savers, guest
//! artefacts, wizard form, network sessions, lifecycle, creation);
//! this module keeps the liveness/version helpers, the module
//! documentation and the re-exports that preserve every
//! pre-split `crate::vm::*` path.

mod create;
mod form;
mod guest;
mod lifecycle;
mod network;
mod settings;

// Re-exports preserving every pre-split `crate::vm::*` path
// (the crate root and sibling modules name these items there).
pub(crate) use create::*;
pub(crate) use form::*;
pub(crate) use guest::*;
pub(crate) use lifecycle::*;
pub(crate) use network::*;
pub(crate) use settings::*;

// Items the tests module reaches as `super::...`: they were private
// items of the pre-split `vm.rs`, visible to its child `tests`.
#[cfg(test)]
use lifecycle::sync_provision_args_with;
#[cfg(test)]
use network::LinuxTapPlan;
#[cfg(test)]
use network::linux_safe_iface_name;

use crate::AppResult;
use crate::CtlClient;
use crate::Studio;
use crate::catalog::engine_is_installed;
use crate::constants;
use crate::selected;
use reims_core::prelude::{VmConfig, load_toml};
use std::path::{Path, PathBuf};

// The tests module imports the core contract types through
// `super::` (as it did from the pre-split `vm.rs` imports).
#[cfg(test)]
use reims_core::prelude::GuestForward;

/// Number of configured VMs whose graphics would open a reims-vgpu window.
pub(crate) fn count_windowed_vms(root: &Path) -> usize {
    let Ok(directories) = std::fs::read_dir(root.join("vms")) else {
        return 0;
    };
    directories
        .flatten()
        .filter_map(|entry| load_toml::<VmConfig>(&entry.path().join("vm.toml")).ok())
        .filter(|config| config.graphics != reims_core::contracts::GraphicsMode::SvgaSafe)
        .count()
}

pub(crate) fn tool_version(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    // Bounded like every other host probe: a wedged tool must not
    // stall the caller forever on `--version`.
    let output = reims_platform::run_bounded_output_path(
        path,
        &["--version"],
        crate::output::PROBE_TIMEOUT,
    )?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    })
}

/// Returns true when the selected engine is fully installed and usable.
pub(crate) fn engine_ready(studio: &Studio) -> bool {
    !studio.engine_install.installing
        && selected(studio).is_some_and(|engine| {
            studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str())
                && engine_is_installed(&studio.portable_root, engine)
        })
}

/// Whether the QEMU process named by one VM's own `qemu.pid` is alive:
/// the pidfile-only liveness signal the Machines page and the CLI use per
/// VM name, with no TCP fallback and no global process scan.
pub(crate) fn vm_is_running_for(root: &Path, name: &str) -> bool {
    let vm_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    std::fs::read_to_string(vm_dir.join("qemu.pid"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .is_some_and(reims_platform::qemu_process_is_alive)
}

/// Whether this VM's QEMU process is still alive.
///
/// `reims-ctl` owns the VM and does not expose a TCP QMP port: it starts QEMU
/// with `-qmp unix:<socket>,...` (see [`crate::actions::ctl::qmp_socket_path`])
/// and records the spawned pid in
/// `<vm dir>/qemu.pid`. The pidfile is the VM-specific liveness signal; the
/// legacy TCP probe stays as a fallback for engines that still publish QMP on
/// the port from `settings.toml`. Replacing a running engine's binaries
/// underneath it would corrupt the session, as upstream's `reims-ctl update`
/// also refuses to do.
pub(crate) fn vm_is_running(studio: &Studio) -> bool {
    #[cfg(test)]
    if let Some(result) = studio.vm.liveness_override {
        return result;
    }
    if vm_is_running_for(&studio.portable_root, &studio.vm_name) {
        return true;
    }
    let Ok(port) = studio.form.qmp_port.trim().parse::<u16>() else {
        return false;
    };
    crate::qmp::connect_tcp_loopback(
        std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        constants::VM_STATUS_TIMEOUT,
    )
    .is_ok()
}

/// Path of the QMP socket `reims-ctl` gives this VM's QEMU process.
pub(crate) fn vm_qmp_socket(studio: &Studio) -> PathBuf {
    crate::actions::ctl::qmp_socket_path(&studio.portable_root, &studio.vm_name)
}

/// Builds the full QEMU invocation, including the environment, for the current VM.
pub(crate) fn render_command(studio: &Studio) -> AppResult<String> {
    CtlClient::for_studio(studio)?.run(&["command", &studio.vm_name])
}

#[cfg(test)]
mod tests;
