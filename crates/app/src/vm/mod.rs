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
mod runtime_state;
mod settings;

// Re-exports preserving every pre-split `crate::vm::*` path
// (the crate root and sibling modules name these items there).
pub(crate) use create::*;
pub(crate) use form::*;
pub(crate) use guest::*;
pub(crate) use lifecycle::*;
pub(crate) use network::*;
// The runtime record's names are prefixed at the re-export so they never
// read as generic crate-wide helpers (`clear`, `load`, `probe`).
pub(crate) use runtime_state::{
    Adoption, clear as clear_runtime_record, probe as probe_runtime_record, process_created_unix,
    record_bridge_port as record_runtime_bridge_port, record_started as record_runtime_started,
    recorded_bridge_port as recorded_runtime_bridge_port,
    recorded_bridge_port_with as recorded_runtime_bridge_port_with,
};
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
use reims_core::prelude::{HostArch, HostOs, VmConfig, load_toml};
use std::path::{Path, PathBuf};

// The tests module imports the core contract types through
// `super::` (as it did from the pre-split `vm.rs` imports).
#[cfg(test)]
use reims_core::prelude::GuestForward;

/// Stable label of a graphics mode for records that outlive one build
/// (the suspend identity and the sizing JSON): the serde spelling, never
/// `Debug` output, so a variant rename cannot invalidate a sealed
/// snapshot or change a machine-readable field.
pub(crate) fn graphics_name(graphics: reims_core::contracts::GraphicsMode) -> &'static str {
    use reims_core::contracts::GraphicsMode;
    match graphics {
        GraphicsMode::Reims => "reims",
        GraphicsMode::SvgaSafe => "svga_safe",
        GraphicsMode::Lavapipe => "lavapipe",
    }
}

/// Stable label of a disk controller, like [`graphics_name`]: the serde
/// spelling shared by records and machine-readable output.
pub(crate) fn disk_bus_name(bus: reims_core::contracts::DiskBus) -> &'static str {
    use reims_core::contracts::DiskBus;
    match bus {
        DiskBus::Nvme => "nvme",
        DiskBus::SataLegacy => "sata_legacy",
    }
}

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
    crate::vm_inventory::pidfile_pid(&vm_dir).is_some_and(reims_platform::qemu_process_is_alive)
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
    if vm_is_running_for(&studio.portable_root, &studio.vm.name) {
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
    crate::actions::ctl::qmp_socket_path(&studio.portable_root, &studio.vm.name)
}

/// Whether this build can create arm64 VMs: the bundled `reims-ctl`
/// create-arm path exists only on Linux hosts, independent of the CPU
/// architecture the launcher itself was built for (the engine runs the
/// guest). The settings button, its needs-host note and the ambrosia
/// firmware check all read this one predicate.
pub(crate) fn arm64_vm_supported() -> bool {
    cfg!(target_os = "linux")
}

/// Whether this host can run x86_64 macOS VMs: the engine hands the guest
/// x86_64 hardware, so it needs an x86_64 host. An ARM host can only run
/// arm64 macOS VMs through `reims-ctl`; an x86_64 macOS VM needs an
/// x86_64 host.
pub(crate) fn x86_64_vm_supported() -> bool {
    cfg!(target_arch = "x86_64")
}

/// Refuses the x86_64 VM path when `supported` is false, naming the host
/// the VM needs and the host we are on. The fact is injected so the
/// refusal stays testable on an x86_64 CI host.
fn ensure_x86_64_vm_host(supported: bool) -> Result<(), String> {
    if supported {
        return Ok(());
    }
    Err(format!(
        "x86_64 macOS VMs need an x86_64 host, but this host is {}/{}; on an arm64 host use an arm64 VM through reims-ctl",
        HostOs::current(),
        HostArch::current()
    ))
}

/// Builds the full QEMU invocation, including the environment, for the current VM.
pub(crate) fn render_command(studio: &Studio) -> AppResult<String> {
    CtlClient::for_studio(studio)?.run(crate::actions::ctl::argv::command_args(&studio.vm.name))
}

#[cfg(test)]
mod host_arch_tests {
    use super::{ensure_x86_64_vm_host, x86_64_vm_supported};
    use reims_core::prelude::HostArch;

    /// The x86 VM path is guarded once: an x86_64 host runs x86_64 VMs,
    /// any other host is refused with both sides named (an ARM host uses
    /// reims-ctl's arm64 VM path instead).
    #[test]
    fn x86_64_vm_support_follows_the_host_arch() {
        assert_eq!(x86_64_vm_supported(), cfg!(target_arch = "x86_64"));
        ensure_x86_64_vm_host(true).expect("an x86_64 host runs x86_64 VMs");
        let error = ensure_x86_64_vm_host(false).expect_err("a non-x86_64 host must refuse");
        assert!(error.contains("x86_64"), "{error}");
        assert!(error.contains("reims-ctl"), "{error}");
        assert!(
            error.contains(&HostArch::current().to_string()),
            "the refusal names this host's architecture: {error}"
        );
    }
}

#[cfg(test)]
mod tests;
