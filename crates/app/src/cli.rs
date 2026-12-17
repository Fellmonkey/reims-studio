//! Headless checks used by the local e2e harness and release automation.
//!
//! The GUI needs a display; `--check` and `--e2e` let CI verify that the
//! launcher sees a built engine without opening a window.

use std::fmt;
use std::path::Path;

use reims_core::prelude::{
    Channel, EngineIndex, EngineManifest, HostArch, HostOs, NetworkConfig, NetworkMode,
    ProvisionState, Settings as StudioSettings, StoredProvision, Validate, VmConfig,
    effective_network_config, load_json, load_toml,
};
use reims_engine_mgr::{
    bundle_ovmf_code, check_ovmf_pair, engine_dir, select_release, verify_archive, vm_dir,
};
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

/// The `--check` render's management-MAC fallback: a bridge/off VM
/// whose `mgmt_mac` was never minted (no bridge/off start yet)
/// renders with the guest MAC so the command builds. The live start
/// mints and persists a dedicated management MAC before
/// registration; `--check` must not write `vm.toml`, so the guest
/// MAC stands in for the render only. NAT needs no management MAC
/// and is left untouched.
fn render_mgmt_mac_fallback(vm: &mut VmConfig) {
    let network = effective_network_config(vm);
    if matches!(network.mode, NetworkMode::Nat) || network.mgmt_mac.is_some() {
        return;
    }
    match &mut vm.network {
        Some(stored) => stored.mgmt_mac = Some(vm.mac.clone()),
        None => {
            vm.network = Some(NetworkConfig {
                mode: network.mode,
                uplink_guid: network.uplink_guid,
                uplink_name: network.uplink_name,
                mgmt_mac: Some(vm.mac.clone()),
            });
        }
    }
}

/// Whether `--check` renders the REIMSPROV drive for `provision`:
/// an intent exists, its image is present, the intent is not wiped,
/// and no wipe is pending.
fn provision_rendered(
    provision: Option<&StoredProvision>,
    image_present: bool,
    wipe_pending: bool,
) -> bool {
    provision.is_some_and(|intent| {
        image_present && !wipe_pending && intent.state != ProvisionState::Wiped
    })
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

    let index: EngineIndex = crate::catalog::load_index_any(portable_root, settings.channel)
        .map_err(|error| error.to_string())?;
    index.validate().map_err(|error| error.to_string())?;

    // The VM's recorded engine is authoritative: catalog indexes are cached
    // per channel, so the settings channel's index alone may not contain the
    // recorded build after a channel refresh or an engine switch.
    // `load_index_any` therefore searches every channel's cache.
    let recorded = crate::catalog::recorded_engine_id(portable_root, reims_engine_mgr::DEFAULT_VM);
    let release = match &recorded {
        Some(engine_id) => index
            .engines
            .iter()
            .find(|release| &release.engine_id == engine_id),
        None => select_release(
            &index,
            HostOs::current(),
            HostArch::current(),
            settings.channel,
        ),
    };
    let Some(engine_id) = recorded.or_else(|| release.map(|r| r.engine_id.clone())) else {
        return Err(format!(
            "no {} engine for {}/{} in catalog index",
            settings.channel,
            HostOs::current(),
            HostArch::current()
        ));
    };

    let bundle = engine_dir(portable_root, &engine_id);
    let manifest: EngineManifest =
        load_json(&bundle.join("manifest.json")).map_err(|error| error.to_string())?;
    manifest.validate().map_err(|error| error.to_string())?;
    if !manifest.runs_on(HostOs::current(), HostArch::current()) {
        return Err(format!(
            "engine {} was built for {}/{} but this host is {}/{}",
            manifest.engine_id,
            manifest.os,
            manifest.arch.unwrap_or_default(),
            HostOs::current(),
            HostArch::current()
        ));
    }
    if manifest.launcher_too_old(env!("CARGO_PKG_VERSION")) {
        return Err(format!(
            "engine {} requires launcher >= {} but this launcher is {}",
            manifest.engine_id,
            manifest.min_launcher_version.as_deref().unwrap_or_default(),
            env!("CARGO_PKG_VERSION")
        ));
    }
    if let Some(release) = release {
        if release.launcher_too_old(env!("CARGO_PKG_VERSION")) {
            return Err(format!(
                "engine {} requires launcher >= {} but this launcher is {}",
                release.engine_id,
                release.min_launcher_version.as_deref().unwrap_or_default(),
                env!("CARGO_PKG_VERSION")
            ));
        }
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
    }

    if mode.requires_archive() {
        let Some(release) = release else {
            return Err(String::from(
                "install check needs the engine entry from the catalog index",
            ));
        };
        let archive = portable_root
            .join("cache")
            .join(format!("{}.tar.zst", release.engine_id));
        verify_archive(&archive, &release.archive_sha256).map_err(|error| error.to_string())?;
    }

    let variables = vm_dir(portable_root, reims_engine_mgr::DEFAULT_VM).join("OVMF_VARS.fd");
    if let Some(code) = bundle_ovmf_code(&bundle)
        && variables.exists()
    {
        check_ovmf_pair(&code, &variables).map_err(|error| error.to_string())?;
    }

    let vm_folder = vm_dir(portable_root, reims_engine_mgr::DEFAULT_VM);
    let vm_path = vm_folder.join("vm.toml");
    let mut vm = if vm_path.exists() {
        load_toml(&vm_path).map_err(|error| error.to_string())?
    } else {
        VmConfig::new(reims_engine_mgr::DEFAULT_VM)
    };
    vm.validate().map_err(|error| error.to_string())?;

    let channel = manifest.channel;
    let adapter = EngineAdapter::for_manifest(&manifest).map_err(|error| error.to_string())?;
    let installer_image = vm.installer_attached.then(|| String::from("installer.img"));
    // `--check` parity with the live start: the same socket paths the
    // start path binds (deterministic, nothing is actually bound), so
    // bridge/off VMs render here instead of refusing in the adapter.
    // On Linux the bridge main NIC is the VM's kernel TAP device.
    let sockets =
        crate::actions::ctl::network_socket_paths(portable_root, reims_engine_mgr::DEFAULT_VM);
    #[cfg(target_os = "linux")]
    let tap_ifname = Some(reims_packetbridge::tap_ifname_for(&vm.name));
    #[cfg(not(target_os = "linux"))]
    let tap_ifname = crate::actions::ctl::bridge_tap_ifname(&vm);
    render_mgmt_mac_fallback(&mut vm);
    // The REIMSPROV drive renders only when a start would attach it:
    // the image is on disk, its intent is not wiped, and no wipe is
    // pending (the lifecycle decision's attach preconditions, without
    // claiming the whole boot-context table `--check` cannot judge).
    let provision_image = provision_rendered(
        vm.provision.as_ref(),
        crate::provision::has_provision_image(&vm_folder),
        crate::provision::has_provision_wipe_pending(&vm_folder),
    )
    .then(|| String::from(crate::provision::PROVISION_IMAGE_FILENAME));
    let spec = VmSpec {
        os: manifest.os,
        arch: HostArch::current(),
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
        bridge_socket: Some(sockets.bridge.to_string_lossy().into_owned()),
        tap_ifname,
        mgmt_out_socket: Some(sockets.mgmt_out.to_string_lossy().into_owned()),
        mgmt_in_socket: Some(sockets.mgmt_in.to_string_lossy().into_owned()),
        provision_image,
    };
    let command = adapter.build(&spec).map_err(|error| error.to_string())?;
    Ok(CheckReport {
        engine_id: spec.engine_id,
        abi_version: adapter.abi_version(),
        channel,
        program: command.program,
        argument_count: command.args.len(),
        working_dir: command.working_dir,
        bridge_port: settings.bridge_port,
    })
}

#[cfg(test)]
mod tests {
    use crate::cli::CheckReport;
    #[cfg(target_arch = "x86_64")]
    use crate::cli::Mode;
    #[cfg(target_arch = "x86_64")]
    use crate::cli::check;
    use reims_core::prelude::Channel;
    #[cfg(target_arch = "x86_64")]
    use reims_core::prelude::EngineIndex;
    #[cfg(target_arch = "x86_64")]
    use reims_core::prelude::HostArch;
    #[cfg(target_arch = "x86_64")]
    use reims_core::prelude::HostOs;
    #[cfg(target_arch = "x86_64")]
    use reims_core::prelude::Settings as StudioSettings;
    #[cfg(target_arch = "x86_64")]
    use reims_core::prelude::VmConfig;

    // The platform adapter only renders the x86_64 QEMU command; on ARM hosts
    // the correct product behavior is a refusal (arm64 VMs run through reims-ctl).
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn check_prefers_the_recorded_engine_over_the_settings_channel() {
        use std::collections::BTreeMap;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        // The fixture engine must target this host: check() rejects a
        // manifest for another OS, so a hardcoded win64 bundle could only
        // ever pass on Windows (and hid on Linux behind the clippy failure).
        let host = HostOs::current();
        let prefix = if host == HostOs::Windows {
            "win64"
        } else {
            "linux64"
        };
        let engine_id = format!("{prefix}-development-test");
        let mut settings = StudioSettings::for_host(host);
        settings.channel = Channel::Master;
        crate::fsutil::write_toml(&root.join("settings.toml"), &settings).expect("settings");

        // The cached index only carries the last-refreshed (development)
        // channel, while settings still ask for master.
        let mut release = reims_testkit::release();
        release.engine_id = engine_id.clone();
        release.os = host;
        release.arch = Some(HostArch::current());
        release.archive_sha256 = "0".repeat(64);
        release.archive_size = 1;
        release.url = String::from("https://example.invalid/engine.tar.zst");
        let index = EngineIndex {
            schema_version: 1,
            engines: vec![release],
        };
        std::fs::write(
            root.join("index.json"),
            serde_json::to_string(&index).expect("index json"),
        )
        .expect("index");

        let bundle = root.join("engines").join(&engine_id);
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        let mut manifest = reims_testkit::manifest();
        manifest.engine_id = engine_id.clone();
        manifest.os = host;
        manifest.arch = Some(HostArch::current());
        manifest.source_revision = String::from("abc");
        manifest.qemu_revision = String::from("def");
        manifest.video_prop_name = None;
        manifest.ovmf_code_size = 4_194_304;
        manifest.va_driver_name = None;
        manifest.va_drivers_relpath = None;
        manifest.files = BTreeMap::new();
        manifest.guest_kexts = Vec::new();
        std::fs::write(
            bundle.join("manifest.json"),
            serde_json::to_string(&manifest).expect("manifest json"),
        )
        .expect("manifest");

        let vm_dir = root.join("vms").join("macos-tahoe");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("engine.id"), &engine_id).expect("engine.id");
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &VmConfig::new("macos-tahoe"))
            .expect("vm.toml");

        let report = check(root, Mode::Check).expect("check uses the recorded engine");
        assert_eq!(report.engine_id, engine_id);
        assert_eq!(report.channel, Channel::Development);
    }

    #[cfg(target_arch = "x86_64")]
    fn write_check_root(
        root: &std::path::Path,
        manifest_min_launcher_version: Option<&str>,
        release_min_launcher_version: Option<&str>,
    ) -> String {
        use std::collections::BTreeMap;

        let host = HostOs::current();
        let prefix = if host == HostOs::Windows {
            "win64"
        } else {
            "linux64"
        };
        let engine_id = format!("{prefix}-development-test");
        let mut settings = StudioSettings::for_host(host);
        settings.channel = Channel::Master;
        crate::fsutil::write_toml(&root.join("settings.toml"), &settings).expect("settings");

        let mut release = reims_testkit::release();
        release.engine_id = engine_id.clone();
        release.os = host;
        release.arch = Some(HostArch::current());
        release.min_launcher_version = release_min_launcher_version.map(ToOwned::to_owned);
        release.archive_sha256 = "0".repeat(64);
        release.archive_size = 1;
        release.url = String::from("https://example.invalid/engine.tar.zst");
        let index = EngineIndex {
            schema_version: 1,
            engines: vec![release],
        };
        std::fs::write(
            root.join("index.json"),
            serde_json::to_string(&index).expect("index json"),
        )
        .expect("index");

        let bundle = root.join("engines").join(&engine_id);
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        let mut manifest = reims_testkit::manifest();
        manifest.engine_id = engine_id.clone();
        manifest.os = host;
        manifest.arch = Some(HostArch::current());
        manifest.min_launcher_version = manifest_min_launcher_version.map(ToOwned::to_owned);
        manifest.source_revision = String::from("abc");
        manifest.qemu_revision = String::from("def");
        manifest.video_prop_name = None;
        manifest.ovmf_code_size = 4_194_304;
        manifest.va_driver_name = None;
        manifest.va_drivers_relpath = None;
        manifest.files = BTreeMap::new();
        manifest.guest_kexts = Vec::new();
        std::fs::write(
            bundle.join("manifest.json"),
            serde_json::to_string(&manifest).expect("manifest json"),
        )
        .expect("manifest");

        let vm_dir = root.join("vms").join("macos-tahoe");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("engine.id"), &engine_id).expect("engine.id");
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &VmConfig::new("macos-tahoe"))
            .expect("vm.toml");
        engine_id
    }

    // Same x86_64-only gate: the final assertion renders the VM command.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn check_refuses_engine_requiring_a_newer_launcher() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_check_root(directory.path(), Some("99.0.0"), None);
        let error = check(directory.path(), Mode::Check)
            .expect_err("a manifest requiring launcher 99 must be refused");
        assert!(error.contains("requires launcher >= 99.0.0"), "{error}");

        // The catalog entry alone refusing is enough too.
        let directory = tempfile::tempdir().expect("tempdir");
        write_check_root(directory.path(), None, Some("99.0.0"));
        let error = check(directory.path(), Mode::Check)
            .expect_err("an index entry requiring launcher 99 must be refused");
        assert!(error.contains("requires launcher >= 99.0.0"), "{error}");

        // A minimum this launcher meets still passes.
        let directory = tempfile::tempdir().expect("tempdir");
        write_check_root(directory.path(), Some("0.1.0"), Some("0.1.0"));
        check(directory.path(), Mode::Check).expect("a met minimum passes the check");
    }

    #[cfg(target_arch = "x86_64")]
    fn rewrite_vm(root: &std::path::Path, config: &VmConfig) {
        let vm_dir = root.join("vms").join("macos-tahoe");
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), config).expect("vm.toml");
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn check_renders_bridge_and_off_vms() {
        use reims_core::prelude::{NetworkConfig, NetworkMode};

        // Bridge and off render through the same socket paths the
        // start path binds: `--check` must not refuse them for
        // missing sockets or an unminted management MAC.
        for mode in [NetworkMode::Bridge, NetworkMode::Off] {
            let directory = tempfile::tempdir().expect("tempdir");
            write_check_root(directory.path(), None, None);
            let mut config = VmConfig::new("macos-tahoe");
            config.network = Some(NetworkConfig {
                mode,
                uplink_guid: (mode == NetworkMode::Bridge)
                    .then(|| String::from("{12345678-9abc-def0-1122-334455667788}")),
                uplink_name: None,
                mgmt_mac: None,
            });
            rewrite_vm(directory.path(), &config);
            let report = check(directory.path(), Mode::Check)
                .unwrap_or_else(|error| panic!("{mode:?} VM must render: {error}"));
            assert!(report.argument_count > 0, "{mode:?} renders arguments");
            // The mgmt-MAC fallback is render-only: the stored file
            // still carries no minted management MAC.
            let text = std::fs::read_to_string(directory.path().join("vms/macos-tahoe/vm.toml"))
                .expect("vm.toml");
            assert!(!text.contains("mgmt_mac"), "{mode:?} check writes nothing");
        }
    }

    #[test]
    fn provision_rendering_needs_image_unwiped_and_no_pending_wipe() {
        use crate::cli::provision_rendered;
        use reims_core::prelude::{ProvisionState, StoredProvision};

        let intent = |state| StoredProvision {
            full_name: String::from("Test User"),
            account_name: String::from("testuser"),
            appearance: Default::default(),
            sla_accepted: true,
            state,
        };
        assert!(provision_rendered(
            Some(&intent(ProvisionState::Staged)),
            true,
            false
        ));
        assert!(
            provision_rendered(Some(&intent(ProvisionState::Applied)), true, false),
            "an applied intent with its image still renders"
        );
        assert!(!provision_rendered(
            Some(&intent(ProvisionState::Staged)),
            false,
            false
        ));
        assert!(!provision_rendered(
            Some(&intent(ProvisionState::Wiped)),
            true,
            false
        ));
        assert!(!provision_rendered(
            Some(&intent(ProvisionState::Staged)),
            true,
            true
        ));
        assert!(!provision_rendered(None, true, false));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn check_renders_provision_drive_only_with_its_image() {
        use reims_core::prelude::{ProvisionState, StoredProvision};

        let directory = tempfile::tempdir().expect("tempdir");
        write_check_root(directory.path(), None, None);
        let mut config = VmConfig::new("macos-tahoe");
        config.provision = Some(StoredProvision {
            full_name: String::from("Test User"),
            account_name: String::from("testuser"),
            appearance: Default::default(),
            sla_accepted: true,
            state: ProvisionState::Staged,
        });
        rewrite_vm(directory.path(), &config);
        let without_image = check(directory.path(), Mode::Check).expect("check");
        // A bare `[provision]` intent without its image renders no drive.
        let vm_dir = directory.path().join("vms").join("macos-tahoe");
        std::fs::write(
            crate::provision::provision_image_path(&vm_dir),
            b"provision image",
        )
        .expect("provision image");
        let with_image = check(directory.path(), Mode::Check).expect("check");
        assert!(
            with_image.argument_count > without_image.argument_count,
            "the REIMSPROV drive/device pairs render with the image present"
        );
        // A wiped intent never renders, image or not.
        config.provision.as_mut().expect("intent").state = ProvisionState::Wiped;
        rewrite_vm(directory.path(), &config);
        let wiped = check(directory.path(), Mode::Check).expect("check");
        assert_eq!(wiped.argument_count, without_image.argument_count);
    }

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
