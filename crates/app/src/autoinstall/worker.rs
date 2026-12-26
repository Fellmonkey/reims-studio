//! Production transports for the runner: QMP screendumps in, QMP input
//! out, disk growth through the allowlisted `snapshot`/`qimg` door.
//!
//! Every QMP operation is a short `with_qmp_session` call; all sleeping
//! happens *outside* the session lock so the screen preview keeps its
//! own cadence. No process is spawned here — `qemu-img info` runs inside
//! `crate::snapshot`, the module the architecture allowlist already
//! admits for it.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reims_core::contracts::AutoInstallConfig;

use crate::qmp::{QmpStream, SessionKey};
use crate::screen::RgbaFrame;

use super::ocr::NoneEngine;
use super::runner::{
    Clock, DiskGrowthProbe, FinishAction, FrameSource, InputSink, Runner, RunnerConfig, SystemClock,
};
use super::{WorkerHandle, register};

/// Everything the production worker needs to drive one VM.
#[derive(Debug, Clone)]
pub(crate) struct WorkerParams {
    /// VM name (registry key).
    pub vm_name: String,
    /// Launcher VM folder (`vms/<name>/`): checkpoint + dump live here.
    pub vm_dir: PathBuf,
    /// The VM's QMP socket (see `actions::ctl::qmp_socket_path`).
    pub qmp_socket: PathBuf,
    /// Bundled `qemu-img` binary (read-only info through `snapshot`).
    pub qemu_img: PathBuf,
    /// The VM's system-disk image.
    pub disk: PathBuf,
    /// Locale for the snapshot door's (discarded) messages.
    pub locale: crate::i18n::Locale,
    /// The stored unattended-install intent.
    pub config: AutoInstallConfig,
    /// Portable root, for the finish action's config rewrite and restart.
    pub root: PathBuf,
    /// Installed engine bundle id, for the finish action's restart.
    pub engine_id: String,
    /// GPU selection passed to registration at the finish restart.
    pub gpu_select: String,
}

/// QMP screendumps through `screen::capture_pixels`, dumping to the
/// worker's own throwaway PPM inside the VM folder.
struct QemuFrameSource {
    socket: PathBuf,
    dump: PathBuf,
}

impl FrameSource for QemuFrameSource {
    fn next_frame(&mut self) -> Result<RgbaFrame, String> {
        let (width, height, pixels) =
            crate::screen::capture_pixels(Some(&self.socket), 0, &self.dump)?;
        Ok(RgbaFrame {
            width,
            height,
            pixels,
        })
    }
}

/// Normalized `0..1` to QMP tablet device units (`0..=32767`).
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "only the phase-2 click path converts coordinates; the MVP input sink never clicks, and the helper is pinned by tests; expect unfulfilled on MSRV 1.95 where this lint does not fire yet"
    )
)]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the clamped, rounded value is within 0..=32767 by construction"
)]
fn to_device_units(norm: f64) -> u32 {
    (norm.clamp(0.0, 1.0) * 32_767.0).round() as u32
}

/// QMP input through the bridge typer's shared command construction:
/// `press_keys`/`type_text`/`click_at` send one short operation per
/// session call, so the preview is never starved by a long type run
/// beyond the typer's own per-keystroke pacing.
struct QmpInputSink {
    key: SessionKey,
}

impl QmpInputSink {
    fn run<R>(
        &mut self,
        op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
    ) -> Result<R, String> {
        crate::qmp::with_qmp_session(&self.key, op)
    }
}

impl InputSink for QmpInputSink {
    fn press_keys(&mut self, keys: &[&str]) -> Result<(), String> {
        self.run(|reader| crate::bridge::press_keys(reader, keys))
    }

    fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.run(|reader| crate::bridge::type_text(reader, text))
    }

    fn click(&mut self, x_norm: f64, y_norm: f64) -> Result<(), String> {
        let (x, y) = (to_device_units(x_norm), to_device_units(y_norm));
        self.run(|reader| crate::bridge::click_at(reader, x, y))
    }
}

/// Disk growth through `snapshot::list_snapshots` (`qemu-img info
/// --force-share`, read-only, safe while the VM runs). A failed probe
/// reads as "unknown" (`None`); the runner then leans on frame evidence
/// alone instead of failing the install on a tool hiccup.
struct SnapshotDiskProbe {
    img: PathBuf,
    disk: PathBuf,
    locale: crate::i18n::Locale,
}

impl DiskGrowthProbe for SnapshotDiskProbe {
    fn actual_bytes(&mut self) -> Option<u64> {
        crate::snapshot::list_snapshots(&self.img, &self.disk, self.locale)
            .ok()
            .map(|list| list.disk_actual_bytes)
    }
}

/// The finish action's production wiring, on the host: eject the
/// installer in the saved config (`installer_attached = false`, the
/// runtime scan policy `983299` — the `apply_post_install` pattern
/// without a Studio), then restart the VM through the ordinary restart
/// path so registration re-runs without the installer and the installed
/// system boots to Setup Assistant. The runner checkpoints
/// `finish_done` around this call, so a resume never runs it twice; a
/// failure here pauses for the user and a later resume retries it
/// (both halves are idempotent).
struct ProdFinish {
    root: PathBuf,
    vm_name: String,
    engine_id: String,
    gpu_select: String,
}

impl ProdFinish {
    /// One ordinary VM restart through the lifecycle path (stop,
    /// then start with re-registration judged by the usual stale
    /// check inside `start_vm_sync`).
    fn restart_vm(&self) -> Result<(), String> {
        crate::vm::restart_vm_sync(&crate::vm::VmRestartJob {
            start: crate::vm::VmStartJob {
                root: self.root.clone(),
                name: self.vm_name.clone(),
                engine_id: self.engine_id.clone(),
                installer_kind: crate::InstallerKind::Online,
                gpu_select: self.gpu_select.clone(),
                register: false,
            },
        })
        .map(|_| ())
        .map_err(|error| error.message)
    }
}

impl FinishAction for ProdFinish {
    fn finish(&mut self) -> Result<(), String> {
        crate::vm::apply_vm_update(&self.root, &self.vm_name, |config| {
            config.installer_attached = false;
            config.scan_policy = crate::constants::SCAN_POLICY;
        })?;
        self.restart_vm()
    }

    fn restart(&mut self) -> Result<(), String> {
        self.restart_vm()
    }
}

/// File in `vms/<name>/` serializing the automatic-install driver across
/// processes: the GUI's pipe path and a headless `--cli` run both hold it
/// for the worker's lifetime, so only one process drives a VM.
pub(crate) const WORKER_LOCK_FILE: &str = "autoinstall.lock";

/// Acquires the VM's cross-process worker guard, or says who holds it.
fn acquire_worker_guard(vm_dir: &Path) -> Result<crate::fsutil::FileLock, String> {
    match crate::fsutil::FileLock::try_acquire(&vm_dir.join(WORKER_LOCK_FILE)) {
        Ok(Some(guard)) => Ok(guard),
        Ok(None) => Err(format!(
            "another Reims Studio process is already driving the automatic installation for {}",
            vm_dir.file_name().map_or_else(
                || String::from("this VM"),
                |name| name.to_string_lossy().into_owned()
            )
        )),
        Err(error) => Err(format!(
            "cannot lock the automatic installation for this VM: {error}"
        )),
    }
}

/// Stages the Recovery install script into the bridge share dir,
/// where the public `/reims-install` route serves it to the guest
/// (the runner types one short curl line instead of the whole
/// script). Best-effort: a failed write surfaces as fetch failures
/// in the guest, never as a spawn failure here.
fn write_install_script(root: &Path, vm_name: &str) {
    let share = crate::vm::share_dir(root, vm_name);
    if std::fs::create_dir_all(&share).is_err() {
        return;
    }
    let mut script = super::runner::install_script();
    script.push('\n');
    let _ = reims_core::fsutil::write_atomic(&share.join("reims-install.sh"), script.as_bytes());
}

/// Spawns the install worker for one VM on its own thread, registers its
/// handle (replacing any previous one for the VM), and returns it.
///
/// The thread owns the runner end to end; cancel/pause/status travel
/// through the [`WorkerHandle`]. A failed spawn publishes a `failed`
/// status instead of vanishing. The VM's cross-process guard is held by
/// the thread for the whole run: a second worker (another window's pipe,
/// or a `--cli` run) is refused with a failed status instead of driving
/// the same guest twice.
pub(crate) fn spawn_worker(params: WorkerParams) -> Arc<WorkerHandle> {
    let handle = Arc::new(WorkerHandle::new());
    register(&params.vm_name, Arc::clone(&handle));
    let guard = match acquire_worker_guard(&params.vm_dir) {
        Ok(guard) => guard,
        Err(error) => {
            handle.publish(super::StatusView {
                stage: super::runner::Stage::Failed,
                status: super::runner::RunStatus::Failed,
                message: error,
                pause_reason: None,
                finish_done: false,
                updated_at: super::runner::iso_from_unix(SystemClock.now_unix()),
            });
            return handle;
        }
    };
    let control = handle.control_flags();
    let sink = handle.status_sink();
    write_install_script(&params.root, &params.vm_name);
    let limits = runner_limits(&params.root, &params.vm_name);
    let key = SessionKey::new(Some(params.qmp_socket.clone()), 0);
    let mut runner = Runner::new(
        Box::new(QemuFrameSource {
            socket: params.qmp_socket.clone(),
            dump: params.vm_dir.join("autoinstall.ppm"),
        }),
        Box::new(QmpInputSink { key: key.clone() }),
        Box::new(SnapshotDiskProbe {
            img: params.qemu_img.clone(),
            disk: params.disk.clone(),
            locale: params.locale,
        }),
        Box::new(ProdFinish {
            root: params.root.clone(),
            vm_name: params.vm_name.clone(),
            engine_id: params.engine_id.clone(),
            gpu_select: params.gpu_select.clone(),
        }),
        Box::new(SystemClock),
        Box::new(NoneEngine),
        params.config.clone(),
        limits,
        control,
        Some(sink),
        super::runner::Checkpoint::path_for(&params.vm_dir),
    );
    let thread_name = format!("autoinstall-{}", params.vm_name);
    match std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            // The cross-process guard lives exactly as long as this driver.
            let _guard = guard;
            let _ = runner.run();
        }) {
        Ok(join) => handle.set_join(join),
        Err(error) => {
            handle.publish(super::StatusView {
                stage: super::runner::Stage::Failed,
                status: super::runner::RunStatus::Failed,
                message: format!("cannot start the install worker: {error}"),
                pause_reason: None,
                finish_done: false,
                updated_at: super::runner::iso_from_unix(SystemClock.now_unix()),
            });
        }
    }
    handle
}

/// The QMP socket path helper the UI/CLI wiring will use to build
/// [`WorkerParams`] without reaching into `actions::ctl` internals.
#[must_use]
pub(crate) fn qmp_socket_for(root: &Path, vm_name: &str) -> PathBuf {
    crate::actions::ctl::qmp_socket_path(root, vm_name)
}

/// Runner limits for one VM from the portable root: the bridge port
/// from `settings.toml`, the effective guest network mode from `vm.toml`
/// (NAT when absent or unreadable), and the presence/contents of the
/// staged REIMSPROV image in the VM folder.
#[must_use]
fn runner_limits(root: &Path, vm_name: &str) -> RunnerConfig {
    let config = crate::read_vm_config(root, vm_name).ok();
    let network_mode = config
        .as_ref()
        .map(|config| reims_core::prelude::effective_network_config(config).mode)
        .unwrap_or_default();
    let vm_dir = reims_engine_mgr::vm_dir(root, vm_name);
    let provision_image = crate::provision::has_provision_image(&vm_dir);
    RunnerConfig {
        bridge_port: crate::bridge_port_for(root, vm_name),
        network_mode,
        provision_image,
        provision_account: provision_image
            && config.is_some_and(|config| config.provision.is_some()),
        provision_tools: crate::provision::has_provision_tools_script(&vm_dir),
        ..RunnerConfig::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{acquire_worker_guard, runner_limits, to_device_units};
    use reims_core::contracts::{NetworkConfig, NetworkMode, VmConfig};

    /// One VM has one driver: the guard is exclusive until its holder
    /// drops it (or its process exits, which the OS handles).
    #[test]
    fn a_second_worker_guard_is_refused_until_the_first_releases() {
        let directory = tempfile::tempdir().expect("temp dir");
        let first = acquire_worker_guard(directory.path()).expect("first guard");
        let refused = match acquire_worker_guard(directory.path()) {
            Ok(_) => panic!("a second guard must be refused"),
            Err(error) => error,
        };
        assert!(refused.contains("already driving"), "{refused}");
        drop(first);
        let after = acquire_worker_guard(directory.path()).expect("released");
        drop(after);
    }

    #[test]
    fn device_units_clamp_and_round() {
        assert_eq!(to_device_units(0.0), 0);
        assert_eq!(to_device_units(0.5), 16_384);
        assert_eq!(to_device_units(1.0), 32_767);
        assert_eq!(to_device_units(-0.25), 0);
        assert_eq!(to_device_units(1.5), 32_767);
    }

    #[test]
    fn install_script_is_staged_into_the_share_dir() {
        let directory = tempfile::tempdir().expect("temp dir");
        super::write_install_script(directory.path(), reims_engine_mgr::DEFAULT_VM);
        let staged = std::fs::read_to_string(directory.path().join("share/reims-install.sh"))
            .expect("staged");
        assert!(staged.contains("eraseDisk APFS"), "{staged}");
        assert!(staged.contains("startosinstall"), "{staged}");
        assert!(staged.ends_with('\n'), "{staged:?}");
    }

    #[test]
    fn runner_limits_resolve_the_vm_effective_network_mode() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let vm_dir = root.join("vms/demo");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let vm_toml = vm_dir.join("vm.toml");
        let write = |network: Option<NetworkConfig>| {
            let mut config = VmConfig::new("demo");
            config.network = network;
            std::fs::write(&vm_toml, toml::to_string(&config).expect("vm.toml fixture"))
                .expect("vm.toml");
        };

        write(None);
        assert_eq!(
            runner_limits(root, "demo").network_mode,
            NetworkMode::Nat,
            "a VM without a [network] table is NAT"
        );

        write(Some(NetworkConfig {
            mode: NetworkMode::Bridge,
            uplink_guid: Some("fixture-uplink".to_owned()),
            ..NetworkConfig::nat()
        }));
        assert_eq!(
            runner_limits(root, "demo").network_mode,
            NetworkMode::Bridge,
            "bridge VMs fetch through the management NIC's guestfwd host"
        );

        write(Some(NetworkConfig {
            mode: NetworkMode::Off,
            ..NetworkConfig::nat()
        }));
        assert_eq!(
            runner_limits(root, "demo").network_mode,
            NetworkMode::Off,
            "off VMs also use the management NIC's guestfwd host"
        );

        std::fs::remove_file(&vm_toml).expect("remove vm.toml");
        assert_eq!(
            runner_limits(root, "demo").network_mode,
            NetworkMode::Nat,
            "an unreadable vm.toml falls back to NAT"
        );
    }

    #[test]
    fn runner_limits_read_the_staged_provision_image_contents() {
        use crate::provision::{
            ProvisionAppearance, ProvisionConfig, ProvisionGuestAgent, build_provision_image,
            build_tools_provision_image,
        };

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let vm_dir = root.join("vms/demo");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let mut config = VmConfig::new("demo");
        config.provision = Some(reims_core::contracts::StoredProvision {
            full_name: String::from("Reims Test User"),
            account_name: String::from("reimstest"),
            appearance: reims_core::contracts::ProvisionAppearance::Auto,
            sla_accepted: true,
            state: reims_core::contracts::ProvisionState::Staged,
        });
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("vm.toml fixture"),
        )
        .expect("vm.toml");

        let limits = runner_limits(root, "demo");
        assert!(!limits.provision_image);
        assert!(!limits.provision_account);
        assert!(!limits.provision_tools);

        // An account-only image (no guest-tools payload) has no tools script.
        build_provision_image(
            &vm_dir,
            ProvisionConfig {
                full_name: String::from("Reims Test User"),
                account_name: String::from("reimstest"),
                password: String::from("MyTestPass!99"),
                appearance: ProvisionAppearance::Dark,
                sla_accepted: true,
            },
            None,
        )
        .expect("account-only image");
        let limits = runner_limits(root, "demo");
        assert!(limits.provision_image);
        assert!(limits.provision_account);
        assert!(!limits.provision_tools);

        // A tools-only image carries the daemon script instead.
        config.provision = None;
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("vm.toml fixture"),
        )
        .expect("vm.toml");
        let payload = ProvisionGuestAgent {
            binaries: vec![("gt-tools-guest-agent", b"FIXTURE-AGENT")],
            files: Vec::new(),
            tools_script: Some(String::from("#!/bin/sh\necho tools\n")),
        };
        build_tools_provision_image(&vm_dir, &payload).expect("tools-only image");
        let limits = runner_limits(root, "demo");
        assert!(limits.provision_image);
        assert!(!limits.provision_account);
        assert!(limits.provision_tools);
    }
}
