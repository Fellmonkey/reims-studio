use std::path::{Path, PathBuf};

use reims_core::prelude::{DiskBus, GraphicsMode, Resolution, Validate, VmConfig};
use reims_engine_mgr::{Tool, engine_dir, tool};
use serde_json::json;

use super::super::{CmdOutcome, settings};
use super::args::{GIB_BYTES, InstallerPlan, SizingFlags};

// ---------------------------------------------------------------------
// Host defaults (over the wizard's pure bounds)
// ---------------------------------------------------------------------

/// Host-derived defaults for a new VM: the wizard slider bounds at the
/// host's current samples, plus the sampled free space for the
/// disk-space warning.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostDefaults {
    pub(crate) ram: crate::ui::screens::setup::configure::RamBounds,
    pub(crate) cpus: crate::ui::screens::setup::configure::CpuBounds,
    pub(crate) disk_size_gib: u64,
    pub(crate) free_bytes: Option<u64>,
}

/// Pure defaults-table derivation: RAM available−2048 (floored),
/// recommended 8192 or 3/4 of available; vCPUs 1..logical (fallback 4),
/// recommended physical clamped 1..8; disk 128 GiB (the slider's
/// recommendation at the sampled free space, CLI-unclamped above it).
pub(crate) fn host_defaults_from(
    available_mib: u64,
    logical_cpus: usize,
    physical_cpus: usize,
    free_bytes: Option<u64>,
) -> HostDefaults {
    use crate::ui::screens::setup::configure::{cpu_bounds, disk_slider_bounds, ram_bounds};
    let free_gib = free_bytes.and_then(|bytes| (bytes > 0).then(|| bytes.div_ceil(GIB_BYTES)));
    HostDefaults {
        ram: ram_bounds(available_mib),
        cpus: cpu_bounds(logical_cpus, physical_cpus),
        disk_size_gib: disk_slider_bounds(free_gib).recommended_gib,
        free_bytes,
    }
}

/// The live host defaults for `root`'s volume.
pub(crate) fn host_defaults(root: &Path) -> HostDefaults {
    let logical = std::thread::available_parallelism().map_or(0, |n| n.get());
    host_defaults_from(
        reims_platform::available_memory_mib(),
        logical,
        logical,
        reims_platform::free_bytes_at(root),
    )
}

/// Sizing after explicit values overlay the host defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ResolvedSizing {
    pub(super) ram_mib: u64,
    pub(super) vcpus: u32,
    pub(super) disk_size_gib: u64,
    pub(super) resolution: Resolution,
    /// Whether `--resolution` was named: an explicit size is exact and
    /// turns the wizard's auto-resolution preset off.
    pub(super) resolution_explicit: bool,
    pub(super) displays: u32,
    pub(super) graphics: GraphicsMode,
    pub(super) disk_bus: DiskBus,
    pub(super) audio: bool,
}

pub(super) fn resolve_sizing(
    explicit: &SizingFlags,
    disk_size_gib: Option<u64>,
    defaults: &HostDefaults,
) -> ResolvedSizing {
    ResolvedSizing {
        ram_mib: explicit.memory_mib.unwrap_or(defaults.ram.recommended_mib),
        vcpus: explicit
            .cpus
            .unwrap_or_else(|| u32::try_from(defaults.cpus.recommended_cpus).unwrap_or(u32::MAX)),
        disk_size_gib: disk_size_gib.unwrap_or(defaults.disk_size_gib),
        resolution: explicit.resolution.unwrap_or_default(),
        resolution_explicit: explicit.resolution.is_some(),
        displays: explicit.displays.unwrap_or(1),
        graphics: explicit.graphics.unwrap_or(GraphicsMode::Reims),
        disk_bus: explicit.disk_bus.unwrap_or(DiskBus::Nvme),
        audio: explicit.audio.unwrap_or(true),
    }
}

/// Contract validation of one resolved sizing (the usage-error gate).
pub(super) fn validate_sizing(name: &str, sizing: &ResolvedSizing) -> Result<(), String> {
    let mut config = VmConfig::new(name.to_owned());
    config.ram_mib = sizing.ram_mib;
    config.vcpus = sizing.vcpus;
    config.disk_size_gib = sizing.disk_size_gib;
    config.resolution = sizing.resolution;
    config.displays = sizing.displays;
    config.graphics = sizing.graphics;
    config.disk_bus = sizing.disk_bus;
    config.audio = sizing.audio;
    config.validate().map_err(|error| error.to_string())
}

/// An explicit value above the host limit is an operational failure
/// (exit 1) naming both sides, never a silent clamp.
pub(super) fn host_limit_failure(
    memory_mib: Option<u64>,
    cpus: Option<u32>,
    defaults: &HostDefaults,
) -> Option<CmdOutcome> {
    if let Some(requested) = memory_mib
        && requested > defaults.ram.max_mib
    {
        let message = format!(
            "requested memory {requested} MiB exceeds the host limit {} MiB",
            defaults.ram.max_mib
        );
        return Some(CmdOutcome::fail_with(
            json!({
                "error": message,
                "field": "memory",
                "requested": requested,
                "requested_mib": requested,
                "available": defaults.ram.max_mib,
                "available_mib": defaults.ram.max_mib,
            }),
            message,
        ));
    }
    if let Some(requested) = cpus
        && usize::try_from(requested).unwrap_or(usize::MAX) > defaults.cpus.logical
    {
        let message = format!(
            "requested cpus {requested} exceeds the host logical cpu count {}",
            defaults.cpus.logical
        );
        return Some(CmdOutcome::fail_with(
            json!({
                "error": message,
                "field": "cpus",
                "requested": requested,
                "available": defaults.cpus.logical,
            }),
            message,
        ));
    }
    None
}

/// The soft disk-space warning: a thin qcow2 needs little host space up
/// front, so exceeding free space warns but never blocks.
pub(super) fn disk_space_warning(
    sizing: &ResolvedSizing,
    defaults: &HostDefaults,
) -> Option<String> {
    let free = defaults.free_bytes?;
    let wanted = sizing.disk_size_gib.checked_mul(GIB_BYTES)?;
    (wanted > free).then(|| {
        format!(
            "disk size {} GiB exceeds free space {} GiB (thin disk; it grows on demand)",
            sizing.disk_size_gib,
            free.div_ceil(GIB_BYTES)
        )
    })
}

// ---------------------------------------------------------------------
// Engine preflight and job building
// ---------------------------------------------------------------------

pub(super) struct EnginePreflight {
    pub(super) settings: reims_core::prelude::Settings,
    pub(super) engine_id: String,
}

/// Resolves one engine tool inside its bundle: `(portable root, engine
/// id, tool) -> path`. The production resolver is the bundle layout
/// ([`bundle_tool`]); tests substitute script shims through it (the
/// `CloneIo` pattern from `vm_clone.rs`, the `&dyn Fn` probe pattern
/// from `vm_set_outcome_inner`).
pub(super) type ToolResolver<'a> = dyn Fn(&Path, &str, Tool) -> PathBuf + 'a;

/// How an imported VM registers with `reims-ctl`:
/// `(root, name, engine_id, offline, gpu_select) -> ()`. The
/// production implementation is `register_vm` (in `run`).
pub(super) type RegisterVm<'a> = dyn Fn(&Path, &str, &str, bool, &str) -> Result<(), String> + 'a;

/// The production [`ToolResolver`]: the tool's path inside the installed
/// bundle (`bin/qemu-img.exe` on Windows, `bin/qemu-img` elsewhere).
pub(super) fn bundle_tool(root: &Path, engine_id: &str, tool_kind: Tool) -> PathBuf {
    tool(root, engine_id, tool_kind)
}

/// The installed engine and its tools, resolved before any folder is
/// created: the settings channel's installed bundle (never a
/// not-yet-unpacked catalog pick), `qemu-img` and `reims-ctl` present,
/// and `reims-util` present or the bundle's firmware fallback files
/// (the shape `provision_vm` accepts for older bundles).
pub(super) fn preflight_engine(root: &Path) -> Result<EnginePreflight, String> {
    preflight_engine_with(root, &bundle_tool)
}

/// [`preflight_engine`] with the tool resolution injected, so the
/// import happy-path can run against shim tools on every host (a
/// `.cmd` shim can stand in for `qemu-img` once the resolver returns
/// its path, but never for the bundle's `qemu-img.exe` name).
pub(super) fn preflight_engine_with(
    root: &Path,
    resolve_tool: &ToolResolver<'_>,
) -> Result<EnginePreflight, String> {
    let settings = settings(root)?;
    // The catalog is only the fallback for an engine the default VM has not
    // recorded: a recorded engine.id stays usable when the catalog cannot
    // be read, but when nothing resolves the refusal names the catalog's
    // own error instead of claiming no engine is installed.
    let loaded = crate::catalog::load_channel(root, settings.channel);
    let engine_id = crate::catalog::installed_engine_id(
        root,
        reims_engine_mgr::DEFAULT_VM,
        settings.channel,
        loaded.as_deref().unwrap_or_default(),
    );
    let engine_id = match (engine_id, &loaded) {
        (Some(engine_id), _) => engine_id,
        (None, Ok(_)) => {
            return Err(String::from(
                "no installed engine found (open the GUI once or install an engine first)",
            ));
        }
        (None, Err(error)) => {
            return Err(format!("cannot read the engine catalog: {error}"));
        }
    };
    let missing =
        |tool_name: &str| format!("engine tool {tool_name} is missing from the installed bundle");
    if !resolve_tool(root, &engine_id, Tool::QemuImg).is_file() {
        return Err(missing("qemu-img"));
    }
    if !resolve_tool(root, &engine_id, Tool::ReimsCtl).is_file() {
        return Err(missing("reims-ctl"));
    }
    if !resolve_tool(root, &engine_id, Tool::ReimsUtil).is_file() {
        let firmware = engine_dir(root, &engine_id).join("firmware");
        if !(firmware.join("OpenCore.qcow2").is_file() && firmware.join("OVMF_VARS.fd").is_file()) {
            return Err(missing("reims-util"));
        }
    }
    Ok(EnginePreflight {
        settings,
        engine_id,
    })
}

pub(super) fn check_macos_installable(plan: &InstallerPlan, version: &str) -> Result<(), String> {
    let installable = match plan {
        InstallerPlan::Online => crate::macos_version::installable_online(version),
        InstallerPlan::Offline | InstallerPlan::Skip => {
            crate::macos_version::installable_offline(version)
        }
        InstallerPlan::Custom(_) => crate::macos_version::MacOsVersion::parse(version).is_ok(),
    };
    if installable {
        return Ok(());
    }
    let newest = crate::macos_version::newest_supported_family();
    let build_online = matches!(plan, InstallerPlan::Online)
        && matches!(
            crate::macos_version::MacOsVersion::parse(version),
            Ok(crate::macos_version::MacOsVersion::Build(_))
        );
    if build_online {
        return Err(format!(
            "macOS build {version} can only be installed from an offline installer \
             (newest supported family: {newest})"
        ));
    }
    if matches!(
        plan,
        InstallerPlan::Online | InstallerPlan::Offline | InstallerPlan::Skip
    ) && crate::macos_version::newer_than_bundled_supports(version)
    {
        return Err(format!(
            "macOS {version} runs only on Apple Silicon Macs, so it cannot run in \
             this Intel VM (newest supported family: {newest})"
        ));
    }
    Err(format!(
        "macOS {version} cannot be installed by the bundled installer \
         (newest supported family: {newest})"
    ))
}
