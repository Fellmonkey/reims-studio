//! Headless checks used by the local e2e harness and release automation.
//!
//! The GUI needs a display; `--check` and `--e2e` let CI verify that the
//! launcher sees a built engine without opening a window.

use std::fmt;
use std::path::Path;

use reims_core::prelude::{
    Channel, EngineIndex, EngineManifest, HostOs, Settings as StudioSettings, Validate, VmConfig,
    load_json, load_toml,
};
use reims_engine_mgr::{check_ovmf_pair, engine_dir, select_release, verify_archive, vm_dir};
use reims_platform::{EngineAdapter, VmSpec};

/// Result of a headless launcher check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    /// Selected engine folder name.
    pub engine_id: String,
    /// Declared ABI version.
    pub abi_version: u32,
    /// Engine channel from `settings.toml`.
    pub channel: Channel,
    /// Rendered QEMU binary path.
    pub program: String,
    /// Number of rendered QEMU arguments.
    pub argument_count: usize,
    /// VM working directory.
    pub working_dir: String,
    /// Guest bridge port from settings.
    pub bridge_port: u16,
}

impl fmt::Display for CheckReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "engine: {}", self.engine_id)?;
        writeln!(formatter, "abi: {}", self.abi_version)?;
        writeln!(formatter, "channel: {}", self.channel)?;
        writeln!(formatter, "qemu: {}", self.program)?;
        writeln!(formatter, "arguments: {}", self.argument_count)?;
        writeln!(formatter, "working_dir: {}", self.working_dir)?;
        write!(formatter, "bridge_port: {}", self.bridge_port)
    }
}

/// How much of the portable bundle a headless run must verify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Verify the installed engine and rendered VM command.
    Check,
    /// Also re-hash the engine archive, as release automation does.
    Install,
}

impl Mode {
    const fn requires_archive(self) -> bool {
        matches!(self, Self::Install)
    }
}

/// Verifies that `portable_root` contains a usable engine and VM.
///
/// # Errors
///
/// Returns a human-readable error for a missing or invalid contract.
pub fn check(portable_root: &Path, mode: Mode) -> Result<CheckReport, String> {
    let settings: StudioSettings =
        load_toml(&portable_root.join("settings.toml")).map_err(|error| error.to_string())?;
    settings.validate().map_err(|error| error.to_string())?;

    let index: EngineIndex =
        load_json(&portable_root.join("index.json")).map_err(|error| error.to_string())?;
    index.validate().map_err(|error| error.to_string())?;
    let release = select_release(&index, HostOs::current(), settings.channel).ok_or_else(|| {
        format!(
            "no {} engine for {} in index.json",
            settings.channel,
            HostOs::current()
        )
    })?;

    let bundle = engine_dir(portable_root, &release.engine_id);
    let manifest: EngineManifest =
        load_json(&bundle.join("manifest.json")).map_err(|error| error.to_string())?;
    manifest.validate().map_err(|error| error.to_string())?;
    if manifest.abi_version != release.abi_version {
        return Err(String::from("manifest and index disagree on abi_version"));
    }
    if manifest.engine_id != release.engine_id {
        return Err(format!(
            "manifest engine_id {} != index {}",
            manifest.engine_id, release.engine_id
        ));
    }
    if manifest.os != release.os {
        return Err(format!(
            "manifest os {} != index {}",
            manifest.os, release.os
        ));
    }
    if manifest.channel != release.channel {
        return Err(format!(
            "manifest channel {} != index {}",
            manifest.channel, release.channel
        ));
    }
    if manifest.supported_macos_range != release.supported_macos_range {
        return Err(format!(
            "manifest macOS range {} != index {}",
            manifest.supported_macos_range, release.supported_macos_range
        ));
    }

    if mode.requires_archive() {
        let archive = portable_root
            .join("cache")
            .join(format!("{}.tar.zst", release.engine_id));
        verify_archive(&archive, &release.archive_sha256).map_err(|error| error.to_string())?;
    }

    let variables = vm_dir(portable_root, reims_engine_mgr::DEFAULT_VM).join("OVMF_VARS.fd");
    if let Some(code) = crate::bundle_ovmf_code(&bundle)
        && variables.exists()
    {
        check_ovmf_pair(&code, &variables).map_err(|error| error.to_string())?;
    }

    let vm_path = vm_dir(portable_root, reims_engine_mgr::DEFAULT_VM).join("vm.toml");
    let vm = if vm_path.exists() {
        load_toml(&vm_path).map_err(|error| error.to_string())?
    } else {
        VmConfig::new(reims_engine_mgr::DEFAULT_VM)
    };
    vm.validate().map_err(|error| error.to_string())?;

    let adapter = EngineAdapter::for_manifest(&manifest).map_err(|error| error.to_string())?;
    let installer_image = vm.installer_attached.then(|| String::from("installer.img"));
    let spec = VmSpec {
        os: manifest.os,
        engine_id: manifest.engine_id.clone(),
        manifest,
        vm,
        installer_image,
        qmp_port: settings.qmp_port,
        bridge_port: settings.bridge_port,
        shader_cache_dir: String::from("../../cache/shaders/default"),
        disable_video_decode: false,
        gpu_select: settings.gpu_select.clone(),
        gpu_ids: None,
        gpu_driver_file: None,
    };
    let command = adapter.build(&spec).map_err(|error| error.to_string())?;
    Ok(CheckReport {
        engine_id: spec.engine_id,
        abi_version: adapter.abi_version(),
        channel: settings.channel,
        program: command.program,
        argument_count: command.args.len(),
        working_dir: command.working_dir,
        bridge_port: settings.bridge_port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_report_display_is_stable() {
        let report = CheckReport {
            engine_id: String::from("win64-development-abc123"),
            abi_version: 2,
            channel: Channel::Development,
            program: String::from(r"C:\Reims\engines\win64-development-abc123\qemu.exe"),
            argument_count: 42,
            working_dir: String::from(r"C:\Reims\vms\default"),
            bridge_port: 8080,
        };
        let expected = concat!(
            "engine: win64-development-abc123\n",
            "abi: 2\n",
            "channel: development\n",
            "qemu: C:\\Reims\\engines\\win64-development-abc123\\qemu.exe\n",
            "arguments: 42\n",
            "working_dir: C:\\Reims\\vms\\default\n",
            "bridge_port: 8080",
        );
        assert_eq!(report.to_string(), expected);
    }
}
