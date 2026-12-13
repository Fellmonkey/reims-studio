//! Virtual-machine lifecycle: configuration, creation, provisioning, start and resume.

use crate::AppError;
use crate::AppResult;
use crate::CtlClient;
use crate::InstallerKind;
use crate::Message;
use crate::Studio;
use crate::VmCreateJob;
use crate::args::{join_args, merge_incoming_defer};
use crate::catalog::engine_is_installed;
use crate::constants;
use crate::fsutil;
use crate::host_setup;
use crate::host_setup::set_portable_env;
use crate::output;
use crate::selected;
use crate::suspend;
use iced::Task;
use reims_core::contracts::{HiDpi, Resolution};
use reims_core::prelude::DiskBus;
use reims_core::prelude::EngineManifest;
use reims_core::prelude::GraphicsMode;
use reims_core::prelude::GuestForward;
use reims_core::prelude::KeymapConfig;
use reims_core::prelude::Validate;
use reims_core::prelude::VmConfig;
use reims_core::prelude::effective_resolution;
use reims_core::prelude::load_json;
use reims_core::prelude::load_toml;
use reims_core::prelude::resolution_setting;
use reims_engine_mgr::Tool;
use reims_engine_mgr::engine_dir;
use reims_engine_mgr::tool;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

/// Inputs needed to register and start the VM on a worker thread.
#[derive(Debug, Clone)]
pub(crate) struct VmStartJob {
    pub(crate) root: PathBuf,
    pub(crate) name: String,
    pub(crate) engine_id: String,
    pub(crate) installer_kind: InstallerKind,
    pub(crate) gpu_select: String,
    /// Register the VM in reims-ctl before starting it; a VM started from the
    /// dashboard is already registered.
    pub(crate) register: bool,
}

/// The config handed to registration for one start: with auto-resolution
/// on, the target display's recommended size replaces the stored one (the
/// stored resolution remains the fallback when no display can be read).
/// The stored config itself is never rewritten by a start.
fn resolved_for_start(config: &VmConfig) -> VmConfig {
    if !config.auto_resolution {
        return config.clone();
    }
    let monitors = reims_platform::enumerate_monitors();
    if let Some(monitor) =
        reims_platform::pick_target_monitor(&monitors, config.target_display.as_deref())
    {
        let advice = reims_platform::recommend_resolution(&monitor);
        let mut resolved = config.clone();
        resolved.resolution = effective_resolution(config, Some((advice.width, advice.height)));
        resolved.hidpi = if advice.hidpi_two_x {
            HiDpi::TwoX
        } else {
            HiDpi::OneX
        };
        return resolved;
    }
    let mut resolved = config.clone();
    resolved.resolution =
        effective_resolution(config, crate::host_facts::current_screen_resolution());
    resolved
}

/// Registers the VM in reims-ctl and starts QEMU, off the UI thread.
///
/// Registration runs `reims-ctl` subprocesses and the launch spawns QEMU, so
/// both must never run inside an `update` tick on the UI thread.
pub(crate) fn start_vm_sync(job: &VmStartJob) -> Result<VmConfig, String> {
    let client = CtlClient::at(&job.root, &job.engine_id);
    let config = read_vm_config(&job.root, &job.name).map_err(|error| error.to_string())?;
    // The config registration will be planned from: with auto-resolution
    // on, the target display's size replaces the stored one, so the
    // staleness check below must judge the resolved size, not the stored
    // one. The installed tool's shape support decides the spelling.
    let start_config = resolved_for_start(&config);
    let shape_supported = client.shape_supported();
    let expected_resolution = resolution_setting(
        start_config.resolution,
        start_config.lock_aspect_ratio,
        start_config.graphics.supports_aspect_lock(),
        shape_supported,
    );
    // A portable folder that moved, or an engine that changed since the VM
    // was registered, leaves absolute paths in reims-ctl's vm.toml pointing
    // at the old location; recreate the registration instead of failing.
    let register = job.register
        || crate::actions::ctl::ctl_registration_stale(
            &job.root,
            &job.name,
            &job.engine_id,
            &crate::actions::ctl::RegistrationExpectation {
                installer_attached: config.installer_attached,
                forwards: &config.forwards,
                graphics: config.graphics,
                expected_resolution: &expected_resolution,
                expected_displays: start_config.displays,
                vcpus: start_config.vcpus,
                ram_mib: start_config.ram_mib,
                audio: start_config.audio,
                gpu_select: &job.gpu_select,
                disk_controller: start_config.disk_bus,
            },
        );
    if register {
        client
            .register(
                &start_config,
                job.installer_kind == InstallerKind::Offline,
                &job.gpu_select,
            )
            .map_err(|error| error.to_string())?;
    }
    // A shape registered above needs no env at start; only a pre-shape
    // bundle gets the legacy switch (see `legacy_aspect_lock_env`).
    let set_legacy_aspect_lock_env =
        crate::actions::ctl::legacy_aspect_lock_env(&config, shape_supported);
    client
        .start(&job.name, set_legacy_aspect_lock_env)
        .map_err(|error| error.to_string())?;
    Ok(config)
}

/// Builds the start job for one inventoried VM: the Machines page starts a
/// non-active VM from its scanned entry (its own recorded engine, a fresh
/// registration), never through the studio's active-VM state.
pub(crate) fn vm_start_job_for_entry(
    root: &Path,
    name: &str,
    engine_id: &str,
    gpu_select: &str,
) -> VmStartJob {
    VmStartJob {
        root: root.to_path_buf(),
        name: name.to_owned(),
        engine_id: engine_id.to_owned(),
        installer_kind: InstallerKind::Online,
        gpu_select: gpu_select.to_owned(),
        register: true,
    }
}

/// Starts the VM lifecycle on a background task; the window stays responsive.
pub(crate) fn start_vm_task(studio: &Studio, register: bool) -> Task<Message> {
    let job = VmStartJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        engine_id: studio.engine_id().unwrap_or_default().to_owned(),
        installer_kind: studio.installer.kind,
        gpu_select: studio.gpu.select.clone(),
        register,
    };
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || start_vm_sync(&job)).await {
                Ok(result) => result,
                Err(error) => Err(crate::i18n::Translator::new(locale).format_args(
                    "act-vm-start-task-failed",
                    Some(&crate::i18n::make_args([(
                        "error",
                        crate::i18n::owned_arg(error.to_string()),
                    )])),
                )),
            }
        },
        Message::VmStarted,
    )
}

/// Starts importing the wizard's existing disk image into the fresh VM
/// on a background task, mirroring the installer preparation: the busy
/// toast shows while `qemu-img convert` runs with progress, success
/// hands straight to the registering start, and failure parks in the
/// Failed state the Install step's Retry acts on. The cancel flag rides
/// an `Arc` into the worker, so `Message::CancelDiskImport` only has to
/// set it.
pub(crate) fn start_disk_import_task(studio: &mut Studio) -> Task<Message> {
    use crate::ui::theme::Notice;
    let Some(engine_id) = studio.engine_id().map(str::to_owned) else {
        let error = studio.locale.tr("inst-no-engine");
        studio.disk_import.state = crate::state::DiskImportState::Failed(error.clone());
        studio.status = Notice::error(error);
        return Task::none();
    };
    studio.disk_import.progress = Arc::new(AtomicU64::new(0));
    studio.disk_import.cancel = Arc::new(AtomicBool::new(false));
    studio.disk_import.state = crate::state::DiskImportState::Running;
    let progress = studio.disk_import.progress.clone();
    let cancel = studio.disk_import.cancel.clone();
    studio.status = Notice::info(studio.locale.tr("act-importing-disk"));
    studio.toasts.busy(
        studio.locale.tr("act-importing-disk"),
        Some(studio.locale.tr("act-importing-disk-desc")),
    );
    let img = tool(&studio.portable_root, &engine_id, Tool::QemuImg);
    let src = PathBuf::from(studio.installer.source.trim());
    let dst_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::import_disk(&img, &src, &dst_dir, &progress, &cancel, locale)
                    .map_err(|error| error.to_string())
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(format!("disk import task failed: {error}")),
            }
        },
        Message::DiskImported,
    )
}

/// When a still-running QEMU from a previous launcher session started, for
/// adoption at boot: the pidfile names the process and the OS reports its
/// creation time, restoring real uptime instead of claiming "just started".
pub(crate) fn adopted_vm_started_at(ctl_dir: &Path) -> Option<std::time::Instant> {
    let pid: u32 = std::fs::read_to_string(ctl_dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !reims_platform::qemu_process_is_alive(pid) {
        return None;
    }
    let started = reims_platform::process_created_at(pid)
        .and_then(|created| std::time::SystemTime::now().duration_since(created).ok())
        .and_then(|elapsed| std::time::Instant::now().checked_sub(elapsed))
        .unwrap_or_else(std::time::Instant::now);
    Some(started)
}

/// Whether an engine bundle's manifest advertises `capability` in its
/// `capabilities` list. A missing or unparsable manifest advertises
/// nothing.
fn engine_has_capability(root: &Path, engine_id: &str, capability: &str) -> bool {
    let manifest = engine_dir(root, engine_id).join("manifest.json");
    let Ok(raw) = std::fs::read(&manifest) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    value
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|capabilities| {
            capabilities
                .iter()
                .any(|advertised| advertised.as_str() == Some(capability))
        })
}

/// Whether an engine bundle advertises live migration in its manifest.
///
/// Master/development fork builds carry `vm-suspend` (device-snapshot
/// QEMU plus gated capture-replay); patched steelbrain builds do not,
/// because their graphics device blocks migration. Exactness is decided
/// by the engine's capture-replay probe at VM start.
pub(crate) fn engine_supports_suspend(root: &Path, engine_id: &str) -> bool {
    engine_has_capability(root, engine_id, "vm-suspend")
}

/// Whether an engine bundle advertises host-drop reporting in its
/// manifest: builds carrying the `host-drop` capability POST drop
/// reports to the launcher bridge when files land on the engine
/// window (see `REIMS_HOST_DROP_URL` in `actions::ctl`).
pub(crate) fn engine_supports_host_drop(root: &Path, engine_id: &str) -> bool {
    engine_has_capability(root, engine_id, "host-drop")
}

/// Hardware fingerprint of the current VM for suspend sealing and validation.
pub(crate) fn suspend_expectation(studio: &Studio) -> suspend::SuspendExpectation {
    let (engine_id, qemu_revision) = studio
        .installed_engine_id
        .as_deref()
        .map(|id| {
            let manifest_path =
                reims_engine_mgr::engine_dir(&studio.portable_root, id).join("manifest.json");
            let revision = load_json::<EngineManifest>(&manifest_path)
                .map(|manifest| manifest.qemu_revision)
                .unwrap_or_default();
            (id.to_owned(), revision)
        })
        .unwrap_or_default();
    suspend::SuspendExpectation {
        vm_name: studio.vm_name.clone(),
        ram_mib: studio.form.ram.trim().parse().unwrap_or(0),
        vcpus: studio.form.vcpus.trim().parse().unwrap_or(0),
        resolution: studio.form.resolution.clone(),
        graphics: studio.vm_config.as_ref().map_or_else(
            || String::from("unknown"),
            |config| format!("{:?}", config.graphics),
        ),
        disk_bus: studio.vm_config.as_ref().map_or_else(
            || String::from("unknown"),
            |config| format!("{:?}", config.disk_bus),
        ),
        engine_id,
        qemu_revision,
    }
}

/// Ensures an extra-args string carries the `-L` firmware share path,
/// restoring it when a previous round-trip dropped it.
pub(crate) fn with_share_path(args: &str, bios: &Path) -> String {
    if args.contains("share/qemu") {
        return args.to_owned();
    }
    let quoted = join_args(&[
        String::from("-L"),
        bios.to_string_lossy().replace('\\', "/"),
    ]);
    if args.is_empty() {
        quoted
    } else {
        format!("{quoted} {args}")
    }
}

/// Reads the `extra_args` of a `reims-ctl` VM configuration as one
/// shell-split string.
///
/// Current `reims-ctl` writes an array (`["-L", "D:/portable macOS/..."]`);
/// older records used a plain string. Reading only the string form silently
/// dropped the `-L` firmware path on resume, and QEMU then exited failing
/// to find its ROM files.
pub(crate) fn read_extra_args(config_path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(config_path) else {
        return String::new();
    };
    let Ok(value) = text.parse::<toml::Table>() else {
        return String::new();
    };
    match value.get("extra_args") {
        Some(toml::Value::String(args)) => args.clone(),
        Some(toml::Value::Array(items)) => {
            let tokens: Vec<String> = items
                .iter()
                .filter_map(toml::Value::as_str)
                .map(ToOwned::to_owned)
                .collect();
            join_args(&tokens)
        }
        _ => String::new(),
    }
}

/// Inputs needed to resume a suspended VM on a worker thread.
#[derive(Debug, Clone)]
pub(crate) struct VmResumeJob {
    pub(crate) root: PathBuf,
    pub(crate) name: String,
    pub(crate) engine_id: String,
    pub(crate) expected: suspend::SuspendExpectation,
    pub(crate) progress: Arc<AtomicU64>,
    /// Locale captured at task start, for worker-thread error wording.
    pub(crate) locale: crate::i18n::Locale,
}

/// Stops a failed incoming-resume QEMU: QMP `quit` first, `reims-ctl stop`
/// when the quit fails. Cleanup stays best-effort — the resume has already
/// failed, so it must not replace the primary error — but a double failure
/// is returned for the caller to append to that error (surfaced to the user
/// as a status notice and log line) instead of vanishing silently.
pub(crate) fn stop_failed_incoming(
    client: &CtlClient,
    name: &str,
    socket: &Path,
) -> Option<String> {
    let quit_error = suspend::quit_vm(socket).err()?;
    match client.stop(name) {
        Ok(_) => None,
        Err(stop_error) => Some(format!(
            "QMP quit failed: {quit_error}; reims-ctl stop also failed: {stop_error}"
        )),
    }
}

/// Restores a suspended VM: validates the sealed pair, starts QEMU paused
/// with `-incoming defer`, restores the original extra arguments, migrates
/// the saved state in over QMP and continues the guest, off the UI thread.
///
/// The snapshot files are consumed only after the guest runs again, so a
/// failed resume can be retried.
pub(crate) fn resume_vm_sync(job: &VmResumeJob) -> Result<(), String> {
    let client = CtlClient::at(&job.root, &job.engine_id);
    let dir = crate::actions::ctl::ctl_vm_dir(&job.root, &job.name);
    let socket = crate::actions::ctl::qmp_socket_for_dir(&dir, &job.name);
    // An interrupted suspend can have completed its migration without
    // sealing (live source in postmigrate, tmp snapshot, pending marker
    // kept): reconcile that first — seal + quit the source, or surface
    // the honest failed/unknown/missing outcome — instead of letting
    // the validation below dead-end as "no suspend snapshot found"
    // next to the live postmigrate QEMU.
    suspend::reconcile_completed_suspend(&socket, &dir, &job.expected)?;
    let (state, media) = suspend::validate_suspend(&dir, &job.expected)?;
    let mut original_args = read_extra_args(&dir.join("vm.toml"));
    // A registration that lost its `-L` firmware path (an earlier resume
    // round-trip used to drop it) would exit QEMU failing to find ROM
    // files; restore it here so the incoming start can find them. The
    // repaired string is also what gets restored after the start.
    let bios = reims_engine_mgr::engine_dir(&job.root, &job.engine_id)
        .join("share")
        .join("qemu");
    if bios.is_dir() {
        original_args = with_share_path(&original_args, &bios);
    }
    // A resume never re-registers, but the resolution spelling is the
    // registration's to set: a lock (or resolution) changed since the
    // suspend is applied through `reims-ctl set --resolution` before the
    // incoming start reads it, so the toggle takes effect on this resume.
    // A changed display count is a topology change a suspended machine
    // cannot take and still waits for the next fresh start. The legacy
    // env decision is still the live one — a pre-shape bundle reads it at
    // start either way, a shape bundle ignores it.
    let shape_supported = client.shape_supported();
    let (set_legacy_aspect_lock_env, resume_resolution) = match read_vm_config(&job.root, &job.name)
    {
        Ok(config) => {
            let start_config = resolved_for_start(&config);
            let expected = resolution_setting(
                start_config.resolution,
                start_config.lock_aspect_ratio,
                start_config.graphics.supports_aspect_lock(),
                shape_supported,
            );
            (
                crate::actions::ctl::legacy_aspect_lock_env(&start_config, shape_supported),
                Some((expected, start_config.displays)),
            )
        }
        Err(_) => (false, None),
    };
    if let Some((expected, displays)) = &resume_resolution {
        client
            .apply_resume_resolution(&job.name, expected, *displays)
            .map_err(|error| error.to_string())?;
    }
    let incoming_args = merge_incoming_defer(&original_args);
    client
        .set_extra_args(&job.name, &incoming_args)
        .map_err(|error| error.to_string())?;
    let start_result = client.start(&job.name, set_legacy_aspect_lock_env);
    let restore_result = client.set_extra_args(&job.name, &original_args);
    let tr = crate::i18n::Translator::new(job.locale);
    // A failed cleanup never replaces the primary resume error; when both
    // the QMP quit and the `reims-ctl stop` fallback fail, its detail is
    // appended so the still-running QEMU is visible in the reported error.
    let with_cleanup = |primary: String| -> String {
        match stop_failed_incoming(&client, &job.name, &socket) {
            Some(detail) => format!("{primary} ({detail})"),
            None => primary,
        }
    };
    if let Err(error) = start_result {
        return Err(with_cleanup(tr.format_error("vm-start-incoming", error)));
    }
    if let Err(error) = restore_result {
        return Err(with_cleanup(tr.format_error("vm-restore-args", error)));
    }
    if let Err(error) = suspend::resume_from_file(&socket, &dir, &state, &media, &job.progress) {
        return Err(with_cleanup(error));
    }
    // The state is consumed now; a leftover pair would resurrect the same
    // guest at the next boot, so removal failures are worth a log line but
    // must not fail a resume that already succeeded.
    let _ = suspend::remove_suspend_state(&dir);
    Ok(())
}

/// Inputs needed to restart the VM on a worker thread: the start job to
/// run once the running instance (if any) has stopped.
#[derive(Debug, Clone)]
pub(crate) struct VmRestartJob {
    pub(crate) start: VmStartJob,
}

/// What one successful restart did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmRestartOutcome {
    /// The config the VM was started with.
    pub(crate) config: VmConfig,
    /// Whether a QEMU process was alive and had to be stopped first.
    pub(crate) was_running: bool,
    /// Whether the stop half ran (the VM was running and is now stopped
    /// before the start half). The start half of a successful restart
    /// always runs, so this mirrors `was_running` on success; it is the
    /// error half that distinguishes a stop failure from a start failure.
    pub(crate) stopped: bool,
}

/// Why a restart failed, split by half: a stop failure leaves the running
/// VM untouched, a start failure after a successful stop leaves it off —
/// callers must be able to tell the two apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmRestartError {
    /// Human-readable failure text.
    pub(crate) message: String,
    /// Whether a QEMU process was alive when the restart began.
    pub(crate) was_running: bool,
    /// Whether the running instance was stopped before the failure.
    pub(crate) stopped: bool,
    /// Whether the VM holds a suspend snapshot instead of a live process: a
    /// suspended guest cannot be restarted, only resumed (or discarded).
    pub(crate) suspended: bool,
}

impl std::fmt::Display for VmRestartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for VmRestartError {}

/// Restarts the VM: stops the running instance gracefully (the same
/// ACPI-grace-then-QMP-quit path as a plain stop), then starts it fresh,
/// off the UI thread.
///
/// A suspended VM (sealed snapshot, no live process) is refused: restarting
/// it would boot a new guest over the saved state instead of resuming it.
///
/// # Errors
///
/// Returns [`VmRestartError`] with `stopped: false` when the snapshot check
/// or the stop half fails, and with `stopped: true` when the start half
/// fails after the running instance was stopped.
pub(crate) fn restart_vm_sync(job: &VmRestartJob) -> Result<VmRestartOutcome, VmRestartError> {
    let start = &job.start;
    let client = CtlClient::at(&start.root, &start.engine_id);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&start.root, &start.name);
    let was_running = client
        .qemu_pid(&start.name)
        .is_some_and(reims_platform::qemu_process_is_alive);
    if !was_running && suspend::has_suspend_state(&ctl_dir) {
        return Err(VmRestartError {
            message: String::from(
                "VM is suspended; resume it (vm resume) or discard the snapshot instead of restarting",
            ),
            was_running,
            stopped: false,
            suspended: true,
        });
    }
    let mut stopped = false;
    if was_running {
        client.stop(&start.name).map_err(|error| VmRestartError {
            message: format!("failed to stop the VM before restarting: {error}"),
            was_running,
            stopped: false,
            suspended: false,
        })?;
        stopped = true;
    }
    let config = start_vm_sync(start).map_err(|error| VmRestartError {
        message: if stopped {
            format!("VM was stopped but failed to start again: {error}")
        } else {
            format!("VM failed to start: {error}")
        },
        was_running,
        stopped,
        suspended: false,
    })?;
    Ok(VmRestartOutcome {
        config,
        was_running,
        stopped,
    })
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
    let mut command = Command::new(path);
    command.arg("--version");
    host_setup::no_console_window(&mut command);
    let output = command.output().ok()?;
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
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        constants::VM_STATUS_TIMEOUT,
    )
    .is_ok()
}

/// Path of the QMP socket `reims-ctl` gives this VM's QEMU process.
pub(crate) fn vm_qmp_socket(studio: &Studio) -> PathBuf {
    crate::actions::ctl::qmp_socket_path(&studio.portable_root, &studio.vm_name)
}

/// The VM text fields of the wizard, parsed into a validated [`VmConfig`].
///
/// `vm_config`, the background creation job and the inspector all read the
/// same four fields, so the parsing lives here once.
pub(crate) struct VmForm<'a> {
    pub(crate) name: &'a str,
    pub(crate) ram: &'a str,
    pub(crate) vcpus: &'a str,
    pub(crate) disk_size_gib: &'a str,
    pub(crate) resolution: &'a str,
    pub(crate) forwards: &'a [GuestForward],
    pub(crate) auto_guest_setup: bool,
    pub(crate) lock_aspect_ratio: bool,
    pub(crate) displays: u32,
    pub(crate) auto_resolution: bool,
    pub(crate) borderless: bool,
    pub(crate) drop_to_guest: bool,
    pub(crate) ime_bridge: bool,
    pub(crate) clipboard: reims_core::prelude::ClipboardPolicy,
    pub(crate) keymap: KeymapConfig,
    /// The wizard asked to import an existing disk: the config carries
    /// no installer attachment, whatever the fresh-VM default says.
    pub(crate) existing_disk: bool,
    /// Whether the VM gets sound devices.
    pub(crate) audio: bool,
    /// The graphics adapter mode.
    pub(crate) graphics: GraphicsMode,
    /// The system disk controller.
    pub(crate) disk_bus: DiskBus,
    /// Locale for the validation sentences this parse can fail with.
    pub(crate) locale: crate::i18n::Locale,
}

/// The forwards the wizard's three network toggles ask for, in a fixed order:
/// SSH on this host alone, then file sharing and Screen Sharing on the host's
/// network. All off is the empty list, and the command line is unchanged.
pub(crate) fn preset_forwards(ssh: bool, smb: bool, screen_sharing: bool) -> Vec<GuestForward> {
    let mut forwards = Vec::new();
    if ssh {
        forwards.push(GuestForward::ssh_loopback());
    }
    if smb {
        forwards.push(GuestForward::smb_lan());
    }
    if screen_sharing {
        forwards.push(GuestForward::screen_sharing_lan());
    }
    forwards
}

impl VmForm<'_> {
    /// Parses and validates the form without touching the disk.
    pub(crate) fn config(&self) -> AppResult<VmConfig> {
        let tr = crate::i18n::Translator::new(self.locale);
        let ram = self
            .ram
            .parse::<u64>()
            .map_err(|error| AppError::Invalid(tr.format_error("vm-invalid-ram", error)))?;
        let vcpus = self
            .vcpus
            .parse::<u32>()
            .map_err(|error| AppError::Invalid(tr.format_error("vm-invalid-vcpus", error)))?;
        let disk_size_gib = self
            .disk_size_gib
            .parse::<u64>()
            .map_err(|error| AppError::Invalid(tr.format_error("vm-invalid-disk-size", error)))?;
        let (width, height) = self
            .resolution
            .split_once('x')
            .ok_or_else(|| AppError::Invalid(tr.format("vm-resolution-format")))?;
        let mut config = VmConfig::new(self.name.to_owned());
        config.forwards = self.forwards.to_vec();
        config.auto_guest_setup = self.auto_guest_setup;
        config.lock_aspect_ratio = self.lock_aspect_ratio;
        config.displays = self.displays;
        config.auto_resolution = self.auto_resolution;
        config.borderless = self.borderless;
        config.drop_to_guest = self.drop_to_guest;
        config.ime_bridge = self.ime_bridge;
        config.set_clipboard_policy(self.clipboard);
        config.keymap = self.keymap.clone();
        config.audio = self.audio;
        config.graphics = self.graphics;
        config.disk_bus = self.disk_bus;
        // An imported existing disk is the system disk: nothing is
        // attached as an installer, so the registration must not drag a
        // `--installer` path that does not exist.
        if self.existing_disk {
            config.installer_attached = false;
        }
        config.ram_mib = ram;
        config.vcpus = vcpus;
        config.disk_size_gib = disk_size_gib;
        config.resolution.width = width
            .parse()
            .map_err(|_| AppError::Invalid(tr.format("vm-invalid-width")))?;
        config.resolution.height = height
            .parse()
            .map_err(|_| AppError::Invalid(tr.format("vm-invalid-height")))?;
        config.validate()?;
        Ok(config)
    }
}

/// Builds a validated VM config without writing anything to disk.
pub(crate) fn vm_config(studio: &Studio) -> AppResult<VmConfig> {
    let forwards = preset_forwards(
        studio.form.forward_ssh,
        studio.form.forward_smb,
        studio.form.forward_screen_sharing,
    );
    VmForm {
        name: &studio.vm_name,
        ram: &studio.form.ram,
        vcpus: &studio.form.vcpus,
        disk_size_gib: &studio.form.disk_size_gib,
        resolution: &studio.form.resolution,
        forwards: &forwards,
        auto_guest_setup: studio.form.auto_guest_setup,
        lock_aspect_ratio: studio.form.lock_aspect_ratio,
        displays: studio.form.displays,
        auto_resolution: studio.form.auto_resolution,
        borderless: studio.form.borderless,
        drop_to_guest: studio.form.drop_to_guest,
        ime_bridge: studio.form.ime_bridge,
        clipboard: studio.form.clipboard,
        keymap: studio.form.keymap.clone(),
        existing_disk: studio.installer.kind == InstallerKind::ExistingDisk,
        audio: studio.form.audio,
        graphics: studio.form.graphics,
        disk_bus: studio.form.disk_bus,
        locale: studio.locale.active,
    }
    .config()
}

/// Path of a VM's contract file.
pub(crate) fn vm_toml(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join("vm.toml")
}

/// Reads a VM contract from disk; boot, save and the catalog actions all go
/// through this one conversion.
pub(crate) fn read_vm_config(root: &Path, name: &str) -> AppResult<VmConfig> {
    Ok(load_toml(&vm_toml(root, name))?)
}

/// Reads `vms/<name>/vm.toml` for the inspector, or `None` when absent.
pub(crate) fn load_vm_config(root: &Path, name: &str) -> Option<VmConfig> {
    read_vm_config(root, name).ok()
}

/// Captures the UI state a VM creation needs before moving to a worker task.
pub(crate) fn vm_create_job(studio: &Studio) -> AppResult<VmCreateJob> {
    let engine_id = studio
        .engine_id()
        .map(str::to_owned)
        .ok_or_else(|| AppError::Invalid(studio.locale.tr("vm-no-engine-selected")))?;
    Ok(VmCreateJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        ram: studio.form.ram.clone(),
        vcpus: studio.form.vcpus.clone(),
        disk_size_gib: studio.form.disk_size_gib.clone(),
        resolution: studio.form.resolution.clone(),
        token: studio.bridge_token.clone(),
        bridge_port: studio.form.bridge_port.clone(),
        forwards: preset_forwards(
            studio.form.forward_ssh,
            studio.form.forward_smb,
            studio.form.forward_screen_sharing,
        ),
        auto_guest_setup: studio.form.auto_guest_setup,
        lock_aspect_ratio: studio.form.lock_aspect_ratio,
        displays: studio.form.displays,
        auto_resolution: studio.form.auto_resolution,
        borderless: studio.form.borderless,
        drop_to_guest: studio.form.drop_to_guest,
        ime_bridge: studio.form.ime_bridge,
        clipboard: studio.form.clipboard,
        keymap: studio.form.keymap.clone(),
        // The existing-disk source rides the job, not the config: the
        // import itself runs after creation (see `create_vm`).
        disk_import: (studio.installer.kind == InstallerKind::ExistingDisk)
            .then(|| PathBuf::from(studio.installer.source.trim()))
            .filter(|path| !path.as_os_str().is_empty()),
        audio: studio.form.audio,
        graphics: studio.form.graphics,
        disk_bus: studio.form.disk_bus,
        engine_id,
        locale: studio.locale.active,
    })
}

pub(crate) fn create_vm(job: &VmCreateJob) -> AppResult<VmConfig> {
    let config = VmForm {
        name: &job.name,
        ram: &job.ram,
        vcpus: &job.vcpus,
        disk_size_gib: &job.disk_size_gib,
        resolution: &job.resolution,
        forwards: &job.forwards,
        auto_guest_setup: job.auto_guest_setup,
        lock_aspect_ratio: job.lock_aspect_ratio,
        displays: job.displays,
        auto_resolution: job.auto_resolution,
        borderless: job.borderless,
        drop_to_guest: job.drop_to_guest,
        ime_bridge: job.ime_bridge,
        clipboard: job.clipboard,
        keymap: job.keymap.clone(),
        existing_disk: job.disk_import.is_some(),
        audio: job.audio,
        graphics: job.graphics,
        disk_bus: job.disk_bus,
        locale: job.locale,
    }
    .config()?;

    let vm_dir = job.root.join("vms").join(&config.name);
    std::fs::create_dir_all(&vm_dir).map_err(AppError::io)?;
    fsutil::write_toml(&vm_dir.join("vm.toml"), &config)?;
    // The bridge token is written here so the install step can inject it into
    // the guest LaunchAgent later.
    std::fs::write(vm_dir.join("bridge.token"), job.token.as_bytes()).map_err(AppError::io)?;
    // With an existing-disk import the system disk arrives after
    // provisioning (the import renames it into place), so provisioning
    // must not create a fresh placeholder disk first.
    provision_vm(
        &job.root,
        &job.engine_id,
        &config,
        job.locale,
        job.disk_import.is_none(),
    )?;
    prepare_guest_agent(
        &job.root,
        &job.token,
        &job.bridge_port,
        reims_core::contracts::effective_clipboard_policy(&config)
            .limits
            .max_text_bytes,
    )?;
    Ok(config)
}

/// Applies the host-side OpenCore settings right after VM creation, off the
/// UI thread. This is the same write [`set_vm_settings`] performs, without
/// needing the app state, so a failure here never fails the VM creation.
pub(crate) fn apply_host_settings_sync(root: &Path, name: &str) -> Result<(), String> {
    let mut config = read_vm_config(root, name).map_err(|error| error.to_string())?;
    config.scan_policy = constants::SCAN_POLICY;
    config.validate().map_err(|error| error.to_string())?;
    fsutil::write_toml(&vm_toml(root, name), &config).map_err(|error| error.to_string())
}

/// Guest kexts in the order `set.toml` declares them, which is OpenCore's
/// Kernel > Add order. Falls back to alphabetical order for older bundles.
pub(crate) fn kexts_in_order(
    guest: &Path,
    tr: &crate::i18n::Translator,
) -> AppResult<Vec<PathBuf>> {
    let set = guest.join("set.toml");
    let mut names = Vec::new();
    if let Ok(text) = std::fs::read_to_string(&set) {
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("BundlePath = \"")
                && let Some((name, _)) = value.split_once('"')
            {
                names.push(name.to_owned());
            }
        }
    }
    if !names.is_empty() {
        let ordered = names
            .into_iter()
            .map(|name| guest.join(name))
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        if !ordered.is_empty() {
            return Ok(ordered);
        }
    }
    let mut kexts = std::fs::read_dir(guest)
        .map_err(|error| tr.task_error("vm-kexts-list", error))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.extension().is_some_and(|ext| ext == "kext"))
        .collect::<Vec<_>>();
    kexts.sort();
    Ok(kexts)
}

pub(crate) const GUEST_AGENT_PLIST: &str =
    include_str!("../../../guest-agent/reims-clip-agent.plist");

/// Prebuilt x86_64 macOS guest binaries, embedded into the launcher at
/// build time from `crates/app/assets-prebuilt/` (staged by `build.rs`;
/// the release pipeline downloads the macOS build artifacts there before
/// building the launcher, so the launcher `.exe` checksum covers them).
/// An empty slice means this build was compiled without the staged
/// artifacts (a plain dev build): `prepare_guest_agent` then refuses with
/// a clear error instead of serving nothing.
pub(crate) const GUEST_AGENT_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/guest-agent"));
pub(crate) const GUEST_WINGEOM_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wingeom"));
pub(crate) const GUEST_OVERLAYD_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/overlayd"));

/// Version the guest agent is expected to report when it runs the binary
/// embedded in this build: the app crate's own version. Release builds bump
/// the app and `guest-agent` crates together, so a report naming any other
/// version (`agent_version=<crate version>`, emitted unconditionally by the
/// Rust agent) means the guest still runs an older install — autoupdate of
/// the guest agent does not exist, only a bootstrap reinstall.
pub(crate) const GUEST_AGENT_EXPECTED_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Names of the embedded guest binaries that are empty in this build.
fn missing_guest_binaries() -> Vec<&'static str> {
    let mut missing = Vec::new();
    if GUEST_AGENT_BIN.is_empty() {
        missing.push("guest-agent");
    }
    if GUEST_WINGEOM_BIN.is_empty() {
        missing.push("wingeom");
    }
    if GUEST_OVERLAYD_BIN.is_empty() {
        missing.push("overlayd");
    }
    missing
}

/// Single-quotes `value` for a POSIX shell script; delegates to the
/// canonical [`crate::args::shell_quote_str`] so the quoting idiom
/// exists exactly once.
pub(crate) fn shell_quote(value: &str) -> String {
    crate::args::shell_quote_str(value)
}

/// XML-escapes `&`, `<` and `>` for the plist token value, `&` first so
/// the escapes introduced for the other two are not themselves escaped.
pub(crate) fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Renders the LaunchAgent plist for the guest: the bridge token and the
/// SLIRP gateway are substituted into the template's environment and the
/// bridge port replaces the template's `8080`. A non-default clipboard
/// text limit rides along as `REIMS_CLIPBOARD_MAX_BYTES` (the guest
/// agent's legacy-text cap), inserted right after the port entry — the
/// template itself carries no such entry, and at the default limit the
/// rendered plist stays byte-identical to the historical form. The
/// `ProgramArguments`
/// binary path keeps the `/usr/local/bin/guest-agent` placeholder: the
/// guest home is unknown on the host, so the install script rewrites it
/// to the absolute `$HOME/.local/share/reims/guest-agent` (the same
/// sed mechanic the shell agent used).
pub(crate) fn render_guest_plist(
    token: &str,
    bridge_port: u16,
    clipboard_text_max_bytes: u64,
) -> String {
    let plist = GUEST_AGENT_PLIST
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("REPLACE_WITH_GENERATED_TOKEN", &xml_escape(token))
        .replace("REPLACE_WITH_SLIRP_GATEWAY", constants::SLIRP_GATEWAY)
        .replace(
            &format!("<string>{}</string>", constants::DEFAULT_BRIDGE_PORT),
            &format!("<string>{bridge_port}</string>"),
        );
    const DEFAULT_TEXT_MAX_BYTES: u64 = reims_core::contracts::DEFAULT_CLIPBOARD_TEXT_BYTES as u64;
    if clipboard_text_max_bytes == DEFAULT_TEXT_MAX_BYTES {
        plist
    } else {
        // The port entry is the insertion anchor: it is unique in the
        // template, and the XML-escaped token above cannot contain a
        // literal `<string>…</string>` spelling. The value is decimal
        // digits only, so it needs no escaping.
        plist.replace(
            &format!("<string>{bridge_port}</string>"),
            &format!(
                "<string>{bridge_port}</string>\n    <key>REIMS_CLIPBOARD_MAX_BYTES</key>\n    <string>{clipboard_text_max_bytes}</string>"
            ),
        )
    }
}

/// Builds the guest-side install script served as `share/install.sh`.
/// It downloads the embedded binaries and the plist from the bridge
/// `/files/` channel into `.tmp` siblings, smoke-checks the agent
/// binary with `--version` (a failure aborts the install with a visible
/// error before the running agent is touched), only then unloads the
/// old job, renames everything into place, rewrites the plist binary
/// path (guarded: a missing placeholder before the `sed`, or one left
/// behind after it, aborts loudly instead of silently loading a
/// LaunchAgent pointing at a nonexistent path), removes the stale
/// shell-era script and lock files, and loads the new LaunchAgent.
/// There is no shell or `swiftc` fallback: a
/// missing binary fails the download/`curl -f` steps loudly.
pub(crate) fn guest_install_script(token: &str, bridge_port: u16) -> String {
    let shell_token = shell_quote(token);
    let gateway = constants::SLIRP_GATEWAY;
    let curl_opts = "--connect-timeout 5 --max-time 30 --retry 2 --retry-delay 1";
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         base=http://{gateway}:{bridge_port}\n\
         token={shell_token}\n\
         mkdir -p \"$HOME/Library/LaunchAgents\" \"$HOME/.local/bin\" \"$HOME/.local/share/reims\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/files/guest-agent\" -o \"$HOME/.local/share/reims/guest-agent.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/files/wingeom\" -o \"$HOME/.local/share/reims/wingeom.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/files/overlayd\" -o \"$HOME/.local/share/reims/overlayd.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/files/reims-clip-agent.plist\" -o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\"\n\
         chmod +x \"$HOME/.local/share/reims/guest-agent.tmp\" \"$HOME/.local/share/reims/wingeom.tmp\" \"$HOME/.local/share/reims/overlayd.tmp\"\n\
         if ! \"$HOME/.local/share/reims/guest-agent.tmp\" --version >/dev/null 2>&1; then\n\
         echo \"error: downloaded guest-agent binary failed its --version smoke check; installation aborted\" >&2\n\
         exit 1\n\
         fi\n\
         launchctl unload \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\" 2>/dev/null || true\n\
         mv \"$HOME/.local/share/reims/guest-agent.tmp\" \"$HOME/.local/share/reims/guest-agent\"\n\
         mv \"$HOME/.local/share/reims/wingeom.tmp\" \"$HOME/.local/share/reims/wingeom\"\n\
         mv \"$HOME/.local/share/reims/overlayd.tmp\" \"$HOME/.local/share/reims/overlayd\"\n\
         mv \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         agent_bin=\"$HOME/.local/share/reims/guest-agent\"\n\
         agent_bin_escaped=$(printf '%s' \"$agent_bin\" | sed -e 's/\\\\/\\\\\\\\/g' -e 's/&/\\\\&/g' -e 's/|/\\\\|/g')\n\
         if ! grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then\n\
         echo \"error: downloaded plist is missing the /usr/local/bin/guest-agent placeholder; installation aborted\" >&2\n\
         exit 1\n\
         fi\n\
         sed -i '' \"s|/usr/local/bin/guest-agent|$agent_bin_escaped|\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         if grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then\n\
         echo \"error: failed to rewrite the /usr/local/bin/guest-agent placeholder in the plist; installation aborted\" >&2\n\
         exit 1\n\
         fi\n\
         rm -f \"$HOME/.local/bin/reims-clip-agent.sh\" \"$HOME/.local/bin/reims-clip-agent.sh.tmp\"\n\
         rm -f \"$HOME/.local/share/reims/sync.lock\" \"$HOME/.local/share/reims/mount.lock\" \"$HOME/.local/share/reims/sync.lock.trash-\"* \"$HOME/.local/share/reims/mount.lock.trash-\"* \"$HOME/.local/share/reims/sync.lock.reltrash-\"* \"$HOME/.local/share/reims/mount.lock.reltrash-\"*\n\
         rm -rf \"$HOME/.local/share/reims/sync.lock.mutex\" \"$HOME/.local/share/reims/mount.lock.mutex\"\n\
         [ -f \"$HOME/.local/share/reims/overlay.conf\" ] || printf 'position=top-right\\nautohide_secs=6\\nclickthrough=0\\nshow_on_start=1\\n' > \"$HOME/.local/share/reims/overlay.conf\" || true\n\
         if curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/files/ssh-pubkey.txt\" -o \"$HOME/.local/share/reims/ssh-pubkey.txt\" 2>/dev/null && [ -s \"$HOME/.local/share/reims/ssh-pubkey.txt\" ]; then\n\
         mkdir -p \"$HOME/.ssh\" && chmod 700 \"$HOME/.ssh\"\n\
         touch \"$HOME/.ssh/authorized_keys\" && chmod 600 \"$HOME/.ssh/authorized_keys\"\n\
         while IFS= read -r sshkey || [ -n \"$sshkey\" ]; do case \"$sshkey\" in ''|'#'*) continue;; esac; grep -qxF \"$sshkey\" \"$HOME/.ssh/authorized_keys\" 2>/dev/null || printf '%s\\n' \"$sshkey\" >> \"$HOME/.ssh/authorized_keys\"; done < \"$HOME/.local/share/reims/ssh-pubkey.txt\"\n\
         fi\n\
         launchctl load \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         echo 'Reims clipboard agent installed.'\n"
    )
}

/// Writes the guest agent files into the bridge's share folder. The guest
/// fetches them over the existing HTTP bridge (the bundled QEMU has no 9p):
/// the embedded binaries, the rendered plist and the generated install
/// script. `clipboard_text_max_bytes` is the VM policy's text limit:
/// a non-default value reaches the installed agent as
/// `REIMS_CLIPBOARD_MAX_BYTES` in the plist (see
/// [`render_guest_plist`]), so a reinstall picks up the current cap.
/// A build without the embedded binaries (empty `include_bytes!`
/// placeholders from `build.rs`) is refused here with a clear error.
pub(crate) fn prepare_guest_agent(
    root: &Path,
    token: &str,
    bridge_port: &str,
    clipboard_text_max_bytes: u64,
) -> AppResult<()> {
    // The port is interpolated into a shell script and a plist: parse it
    // to the numeric value actually used, never trust the raw text.
    let bridge_port: u16 = bridge_port.trim().parse().map_err(|error| {
        AppError::Invalid(format!("invalid bridge port '{bridge_port}': {error}"))
    })?;
    let token = token.trim();
    let missing = missing_guest_binaries();
    if !missing.is_empty() {
        return Err(AppError::Invalid(format!(
            "guest binaries not bundled in this build: {}. \
             Use a release launcher build (the binaries are embedded at \
             build time), or place them in crates/app/assets-prebuilt/ \
             and rebuild.",
            missing.join(", ")
        )));
    }
    let share = root.join("share");
    std::fs::create_dir_all(&share).map_err(AppError::io)?;
    let plist = render_guest_plist(token, bridge_port, clipboard_text_max_bytes);
    let install = guest_install_script(token, bridge_port);
    for (name, content) in [
        ("reims-clip-agent.plist", plist.as_str()),
        ("install.sh", install.as_str()),
    ] {
        std::fs::write(share.join(name), content).map_err(AppError::io)?;
    }
    for (name, bytes) in [
        ("guest-agent", GUEST_AGENT_BIN),
        ("wingeom", GUEST_WINGEOM_BIN),
        ("overlayd", GUEST_OVERLAYD_BIN),
    ] {
        std::fs::write(share.join(name), bytes).map_err(AppError::io)?;
    }
    Ok(())
}

/// The `qemu-img create` argv for a fresh thin system disk of `gib` GiB:
/// the pure spelling of the creation step in [`provision_vm`], pinned by a
/// unit test (as `plan_registration` pins the `reims-ctl create` argv).
#[must_use]
pub(crate) fn disk_create_args(disk: &Path, gib: u64) -> Vec<String> {
    vec![
        String::from("create"),
        String::from("-f"),
        String::from("qcow2"),
        disk.to_string_lossy().into_owned(),
        format!("{gib}G"),
    ]
}

/// Uses the bundled reims-util to create OpenCore/OVMF for the VM, then the
/// bundled qemu-img to make its thin system disk. Mirrors upstream
/// install-ctl.sh: CI only compiles tools, the launcher does setup work.
pub(crate) fn provision_vm(
    root: &Path,
    engine_id: &str,
    config: &VmConfig,
    locale: crate::i18n::Locale,
    create_disk: bool,
) -> AppResult<()> {
    let tr = crate::i18n::Translator::new(locale);
    let bundle = reims_engine_mgr::engine_dir(root, engine_id);
    let vm_dir = reims_engine_mgr::vm_dir(root, &config.name);
    let util = tool(root, engine_id, Tool::ReimsUtil);
    if util.is_file() {
        let mut command = Command::new(&util);
        set_portable_env(&mut command, root);
        command
            .current_dir(&vm_dir)
            .args(["opencore", "-o", "OpenCore.qcow2"]);
        let guest = bundle.join("firmware").join("guest");
        for kext in kexts_in_order(&guest, &tr)? {
            command.arg("--add-kext").arg(kext);
        }
        let output = command.output().map_err(|error| {
            AppError::Task(tr.format_args(
                "inst-cannot-run-util",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            ))
        })?;
        if !output.status.success() {
            return Err(AppError::Task(tr.format_args(
                "vm-util-opencore-failed",
                Some(&crate::i18n::make_args([(
                    "detail",
                    crate::i18n::owned_arg(output::stderr(&output)),
                )])),
            )));
        }
        // The adapter resolves OVMF_CODE.fd inside the engine bundle.
        std::fs::copy(
            vm_dir.join("OVMF_CODE.fd"),
            bundle.join("firmware").join("OVMF_CODE.fd"),
        )
        .map_err(AppError::io)?;
    } else {
        // Older bundles/tests may ship the generated files directly.
        for name in ["OpenCore.qcow2", "OVMF_VARS.fd"] {
            let source = bundle.join("firmware").join(name);
            if !source.is_file() {
                return Err(AppError::Invalid(tr.format_args(
                    "vm-firmware-missing",
                    Some(&crate::i18n::make_args([(
                        "name",
                        crate::i18n::str_arg(name),
                    )])),
                )));
            }
            // Reprovisioning an existing VM (engine switch) must not reset
            // its firmware variables; only a fresh VM needs the bundle copy.
            // OpenCore always refreshes so the new engine's kexts apply.
            let destination = vm_dir.join(name);
            if name != "OVMF_VARS.fd" || !destination.exists() {
                std::fs::copy(&source, destination).map_err(AppError::io)?;
            }
        }
    }
    std::fs::write(vm_dir.join("engine.id"), engine_id).map_err(AppError::io)?;
    // The system disk is user data once created: engine switches reprovision
    // firmware and OpenCore, never the disk. Only a fresh VM gets a new one,
    // and a VM importing an existing disk (`create_disk` false) gets none
    // here at all — the import renames its converted disk into place next.
    let disk = vm_dir.join("disk.qcow2");
    if disk.exists() || !create_disk {
        return Ok(());
    }
    let img = tool(root, engine_id, Tool::QemuImg);
    if img.is_file() {
        let mut command = Command::new(&img);
        host_setup::no_console_window(&mut command);
        let output = command
            .args(disk_create_args(&disk, config.disk_size_gib))
            .output()
            .map_err(|error| {
                AppError::Task(tr.format_args(
                    "vm-disk-create-run",
                    Some(&crate::i18n::make_args([(
                        "error",
                        crate::i18n::owned_arg(error.to_string()),
                    )])),
                ))
            })?;
        if !output.status.success() {
            return Err(AppError::Task(tr.format_args(
                "vm-disk-create-failed",
                Some(&crate::i18n::make_args([(
                    "detail",
                    crate::i18n::owned_arg(output::stderr(&output)),
                )])),
            )));
        }
    } else {
        std::fs::write(&disk, b"").map_err(AppError::io)?;
    }
    Ok(())
}

/// Applies `update` to the saved VM config, validates and persists it, and
/// refreshes the in-memory copy — the shared tail of every `set_vm_*` saver.
fn update_saved_config(studio: &mut Studio, update: impl FnOnce(&mut VmConfig)) -> AppResult<()> {
    let path = vm_toml(&studio.portable_root, &studio.vm_name);
    let mut config = read_vm_config(&studio.portable_root, &studio.vm_name)?;
    update(&mut config);
    config.validate()?;
    fsutil::write_toml(&path, &config)?;
    studio.vm_config = Some(config);
    Ok(())
}

pub(crate) fn set_vm_settings(
    studio: &mut Studio,
    installer_attached: Option<bool>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.scan_policy = constants::SCAN_POLICY;
        if let Some(value) = installer_attached {
            config.installer_attached = value;
        }
    })
}

/// Replaces the VM's forwarded host ports and saves them as [`set_vm_settings`]
/// saves the other settings. The change applies at the next start: on the next
/// start the saved forwards no longer match the registration, which is then
/// recreated through the usual stale check.
pub(crate) fn set_vm_forwards(studio: &mut Studio, forwards: Vec<GuestForward>) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.forwards = forwards;
    })
}

/// Replaces the VM's keymap and saves it as [`set_vm_forwards`] saves the
/// forwards. It applies to the next CLI `key` command — the keymap is read
/// from `vm.toml` per invocation, so no restart is needed.
pub(crate) fn set_vm_keymap(studio: &mut Studio, keymap: KeymapConfig) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.keymap = keymap;
    })
}

/// Persists a grown system disk size into the saved VM config, so the
/// creation-time `disk_size_gib` stays the ground truth after a host resize
/// (the qcow2 image itself remains authoritative for the actual size).
pub(crate) fn set_vm_disk_size(studio: &mut Studio, disk_size_gib: u64) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.disk_size_gib = disk_size_gib;
    })
}

/// Persists the display form toggles into the saved VM config and
/// refreshes the in-memory copy, so ticks and the next start see them
/// without a reload. Aspect lock, auto-resolution and host-drop apply
/// at the next start (the drop env is a start-time switch); borderless
/// takes effect on the running VM. (The clipboard policy has its own
/// saver, [`set_vm_clipboard_policy`].)
pub(crate) fn set_vm_display_settings(studio: &mut Studio) -> AppResult<()> {
    let lock_aspect_ratio = studio.form.lock_aspect_ratio;
    let displays = studio.form.displays;
    let auto_resolution = studio.form.auto_resolution;
    let borderless = studio.form.borderless;
    let drop_to_guest = studio.form.drop_to_guest;
    let ime_bridge = studio.form.ime_bridge;
    // An empty (or whitespace-only) target means "follow the primary
    // display": stored as unset, never as an empty name the contract
    // would refuse. The trimmed spelling is what the start-time
    // monitor pick compares against.
    let target_display = studio.form.target_display.trim();
    let target_display = (!target_display.is_empty()).then(|| target_display.to_owned());
    update_saved_config(studio, |config| {
        config.lock_aspect_ratio = lock_aspect_ratio;
        config.displays = displays;
        config.auto_resolution = auto_resolution;
        config.borderless = borderless;
        config.drop_to_guest = drop_to_guest;
        config.ime_bridge = ime_bridge;
        config.target_display = target_display.clone();
    })
}

/// Replaces the VM's clipboard policy and saves it as
/// [`set_vm_display_settings`] saves the display settings: the first
/// write migrates the file off the legacy `clipboard_files` bool (the
/// config setter clears it). The new policy also lands in the running
/// bridge's shared handle at once, so a policy change mid-run gates the
/// very next clipboard request; a failed save touches neither.
pub(crate) fn set_vm_clipboard_policy(
    studio: &mut Studio,
    policy: reims_core::prelude::ClipboardPolicy,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.set_clipboard_policy(policy);
    })?;
    if let Some(handle) = &studio.bridge.clipboard_policy_handle {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }
    Ok(())
}

/// Replaces the VM's RAM/vCPU sizing and saves it (validated as a whole
/// config, so an out-of-range pair is refused without writing anything).
/// The change applies at the next start, where the stale-registration
/// check re-registers the new sizing.
pub(crate) fn set_vm_sizing(studio: &mut Studio, ram_mib: u64, vcpus: u32) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.ram_mib = ram_mib;
        config.vcpus = vcpus;
    })
}

/// Replaces the VM's system disk controller and saves it. Refused while
/// the installer is attached: the running boot chain presents the
/// installer as that disk, so the controller may only move once the
/// installer is ejected (upstream's `set` guidance says the same). The
/// change applies at the next start.
pub(crate) fn set_vm_disk_bus(studio: &mut Studio, bus: DiskBus) -> AppResult<()> {
    let config = read_vm_config(&studio.portable_root, &studio.vm_name)?;
    if config.installer_attached {
        return Err(AppError::Invalid(
            studio.locale.tr("act-vm-disk-bus-installer"),
        ));
    }
    update_saved_config(studio, |config| {
        config.disk_bus = bus;
    })
}

/// Replaces the VM's graphics adapter mode and saves it (validated: Safe
/// Mode over a saved resolution above 1080p, or with several displays,
/// is refused without writing). Applies at the next start.
pub(crate) fn set_vm_graphics(studio: &mut Studio, graphics: GraphicsMode) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.graphics = graphics;
    })
}

/// Replaces the VM's audio choice and saves it. Applies at the next
/// start, where registration passes `--audio` from the saved config.
pub(crate) fn set_vm_audio(studio: &mut Studio, audio: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.audio = audio;
    })
}

/// Persists the automatic guest-setup choice into the saved VM config.
/// It is read from `vm.toml` at the installed system's first start, so
/// no restart is needed for it to take effect there.
pub(crate) fn set_vm_auto_guest_setup(studio: &mut Studio, on: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.auto_guest_setup = on;
    })
}

/// Replaces the VM's stored guest resolution and saves it (validated
/// with the whole config). Applies at the next start, where the stale
/// check re-registers the new resolution spelling.
pub(crate) fn set_vm_resolution(studio: &mut Studio, resolution: Resolution) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.resolution = resolution;
    })
}

/// Replaces the VM's verbose-boot (`-v`) choice and saves it. Applies
/// at the next start: the flag is a start-time guest-kernel argument.
pub(crate) fn set_vm_verbose(studio: &mut Studio, verbose: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.verbose = verbose;
    })
}

/// Replaces the VM's guest MAC address and saves it (validated with
/// the whole config: six hex byte pairs, or nothing is written).
/// Applies at the next start, where registration passes `--mac` from
/// the saved config to a fresh registration.
pub(crate) fn set_vm_mac(studio: &mut Studio, mac: String) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.mac = mac;
    })
}

/// Replaces the VM's additional shared folders and saves them
/// (validated with the whole config: safe ids other than the reserved
/// `share`, portable-relative paths, unique ids). Applies at the next
/// start, where the bridge is rebuilt with the folder mounts and the
/// `.reims-folders` manifest the guest agent mounts from.
pub(crate) fn set_vm_shared_folders(
    studio: &mut Studio,
    folders: Vec<reims_core::prelude::SharedFolder>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.shared_folders = folders;
    })
}

/// Replaces the VM's USB passthrough devices and saves them
/// (validated with the whole config: four hex digits per id). Applies
/// at the next start, where the devices are attached at registration.
pub(crate) fn set_vm_usb_devices(
    studio: &mut Studio,
    devices: Vec<reims_core::contracts::UsbDevice>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.usb_devices = devices;
    })
}

/// Builds the full QEMU invocation, including the environment, for the current VM.
pub(crate) fn render_command(studio: &Studio) -> AppResult<String> {
    CtlClient::for_studio(studio)?.run(&["command", &studio.vm_name])
}

#[cfg(test)]
mod tests {
    use super::{
        GUEST_AGENT_BIN, GuestForward, VmConfig, VmForm, guest_install_script, prepare_guest_agent,
        preset_forwards, render_guest_plist, shell_quote, vm_config, xml_escape,
    };
    use reims_core::prelude::KeymapConfig;

    #[test]
    fn guest_scripts_use_the_qemu_default_gateway() {
        // The install script and plist are pure renderings (token/port in,
        // text out), so their shapes stay pinned even in dev builds whose
        // embedded guest binaries are empty placeholders; prepare_guest_agent
        // itself refuses those builds (see the embed test below).
        let install = guest_install_script("token-123", 8080);
        let plist = render_guest_plist("token-123", 8080, 1_048_576);
        // Guest shells choke on CR: a Windows checkout must not leak CRLF through.
        assert!(!install.contains('\r'));
        assert!(!plist.contains('\r'));
        assert!(install.contains("http://10.0.2.2:8080"));
        assert!(plist.contains("<string>10.0.2.2</string>"));
        assert!(
            !plist.contains("REIMS_CLIPBOARD_MAX_BYTES"),
            "the default text cap keeps the historical plist byte-identical"
        );
        assert!(!install.contains("10.222.0.2"));
        assert!(!plist.contains("REPLACE_WITH_SLIRP_GATEWAY"));
        assert!(!plist.contains("REPLACE_WITH_GENERATED_TOKEN"));
        // The plist runs the embedded binary directly; the guest install
        // rewrites the placeholder path to the absolute guest path via sed.
        assert!(plist.contains("<string>/usr/local/bin/guest-agent</string>"));
        assert!(plist.contains("<string>--agent</string>"));
        // Atomic install: the three binaries and the plist download onto .tmp
        // siblings, the agent is smoke-checked, and only then does anything
        // move into place and the LaunchAgent reload.
        assert!(install.contains("-o \"$HOME/.local/share/reims/guest-agent.tmp\""));
        assert!(install.contains("-o \"$HOME/.local/share/reims/wingeom.tmp\""));
        assert!(install.contains("-o \"$HOME/.local/share/reims/overlayd.tmp\""));
        assert!(install.contains("-o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\""));
        assert!(install.contains("\"$HOME/.local/share/reims/guest-agent.tmp\" --version"));
        assert!(install.contains(
            "mv \"$HOME/.local/share/reims/guest-agent.tmp\" \"$HOME/.local/share/reims/guest-agent\""
        ));
        assert!(install.contains(
            "mv \"$HOME/.local/share/reims/wingeom.tmp\" \"$HOME/.local/share/reims/wingeom\""
        ));
        assert!(install.contains(
            "mv \"$HOME/.local/share/reims/overlayd.tmp\" \"$HOME/.local/share/reims/overlayd\""
        ));
        assert!(install.contains(
            "mv \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\""
        ));
        assert!(install.contains("sed -i '' \"s|/usr/local/bin/guest-agent|$agent_bin_escaped|\""));
        // The sed rewrite is guarded on both sides: sed exits 0 when the
        // placeholder is absent, so without the pre/post grep checks a
        // plist missing the placeholder would silently load a LaunchAgent
        // pointing at a nonexistent path.
        assert!(install.contains(
            "if ! grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then"
        ));
        assert!(install.contains(
            "echo \"error: downloaded plist is missing the /usr/local/bin/guest-agent placeholder; installation aborted\" >&2"
        ));
        assert!(install.contains(
            "if grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then"
        ));
        assert!(install.contains(
            "echo \"error: failed to rewrite the /usr/local/bin/guest-agent placeholder in the plist; installation aborted\" >&2"
        ));
        // The smoke gates the reload: `--version` runs before the old job is
        // unloaded, and the unload precedes the load; the sed guards sit
        // between the smoke check and the load.
        let smoke = install.find("--version").expect("smoke");
        let unload = install.find("launchctl unload").expect("unload");
        let sed_guard = install
            .find("failed to rewrite the /usr/local/bin/guest-agent placeholder")
            .expect("sed post-check");
        let load = install.find("launchctl load").expect("load");
        assert!(smoke < unload && unload < sed_guard && sed_guard < load);
        // Stale shell-era artifacts are removed by the install (the rm lines
        // sit between unload and load), and there is no swiftc fallback left.
        assert!(install.contains("rm -f \"$HOME/.local/bin/reims-clip-agent.sh\""));
        assert!(install.contains("\"$HOME/.local/share/reims/sync.lock\""));
        assert!(install.contains("\"$HOME/.local/share/reims/mount.lock\""));
        assert!(!install.contains("swiftc"));
        assert!(install.contains("--connect-timeout 5 --max-time 30 --retry 2 --retry-delay 1"));
        assert!(!install.contains("-o /usr/local/bin"));
        // O4: install seeds overlay.conf defaults, create-if-absent only.
        assert!(install.contains("[ -f \"$HOME/.local/share/reims/overlay.conf\" ] || printf 'position=top-right\\nautohide_secs=6\\nclickthrough=0\\nshow_on_start=1\\n' > \"$HOME/.local/share/reims/overlay.conf\""));
    }

    /// A hostile bridge token (shell + XML metacharacters) must reach
    /// install.sh only single-quoted and the plist only XML-escaped — never
    /// bare, where it would break the script or the plist structure.
    #[test]
    fn guest_agent_escapes_a_hostile_token() {
        let hostile = "tok'en<&>|\\$`x`";
        let install = guest_install_script(hostile, 8080);
        let plist = render_guest_plist(hostile, 8080, 1_048_576);
        let quoted = shell_quote(hostile);
        assert!(
            install.contains(&format!("token={quoted}")),
            "install.sh must carry the single-quoted token:\n{install}"
        );
        assert!(
            !install.contains(&format!("token={hostile}")),
            "the bare hostile token must not appear in install.sh"
        );
        let escaped = xml_escape(hostile);
        assert!(
            plist.contains(&escaped),
            "plist must carry the XML-escaped token:\n{plist}"
        );
        assert!(
            !plist.contains(hostile),
            "the bare hostile token must not appear in the plist"
        );
    }

    /// A non-default policy text limit reaches the installed guest
    /// agent as `REIMS_CLIPBOARD_MAX_BYTES` right after the port entry,
    /// in both directions (raised and lowered); the default renders
    /// the historical plist with no such entry.
    #[test]
    fn guest_plist_carries_a_nondefault_text_cap_only() {
        for cap in [2 * 1024 * 1024_u64, 1024] {
            let plist = render_guest_plist("token-123", 8091, cap);
            let entry = format!(
                "<string>8091</string>\n    <key>REIMS_CLIPBOARD_MAX_BYTES</key>\n    <string>{cap}</string>"
            );
            assert!(plist.contains(&entry), "plist:\n{plist}");
            assert!(!plist.contains('\r'));
        }
        let default_plist = render_guest_plist("token-123", 8091, 1_048_576);
        assert!(!default_plist.contains("REIMS_CLIPBOARD_MAX_BYTES"));
        assert!(default_plist.contains("<string>8091</string>"));
    }

    /// A build without the embedded guest binaries (plain dev build: the
    /// empty placeholders `build.rs` stages when `assets-prebuilt/` has no
    /// artifacts) must refuse to prepare a guest with a clear error naming
    /// what is missing, instead of serving an empty share. With the binaries
    /// staged, prepare writes all three (and no shell-era artifacts).
    #[test]
    fn prepare_guest_agent_requires_embedded_binaries() {
        let directory = tempfile::tempdir().expect("temp dir");
        let result = prepare_guest_agent(directory.path(), "token-123", "8080", 1_048_576);
        if GUEST_AGENT_BIN.is_empty() {
            let error = result.expect_err("empty embed must be refused");
            assert!(
                error.to_string().contains("not bundled"),
                "refusal must be explicit: {error}"
            );
            assert!(!directory.path().join("share").join("guest-agent").exists());
        } else {
            result.expect("embedded binaries");
            let share = directory.path().join("share");
            for name in ["guest-agent", "wingeom", "overlayd"] {
                let bytes = std::fs::read(share.join(name)).expect("binary in share");
                assert!(!bytes.is_empty(), "{name} must be written non-empty");
            }
            assert!(!share.join("clip-agent.sh").exists());
            assert!(share.join("install.sh").is_file());
            assert!(share.join("reims-clip-agent.plist").is_file());
        }
    }

    fn form_with_disk(disk_size_gib: &str) -> VmForm<'_> {
        VmForm {
            name: "macos-tahoe",
            ram: "8192",
            vcpus: "4",
            disk_size_gib,
            resolution: "1920x1080",
            forwards: &[],
            auto_guest_setup: false,
            lock_aspect_ratio: false,
            displays: 1,
            auto_resolution: false,
            borderless: false,
            drop_to_guest: false,
            ime_bridge: false,
            clipboard: reims_core::prelude::ClipboardPolicy::default(),
            keymap: KeymapConfig::default(),
            existing_disk: false,
            audio: true,
            graphics: reims_core::prelude::GraphicsMode::Reims,
            disk_bus: reims_core::prelude::DiskBus::Nvme,
            locale: crate::i18n::Locale::ENGLISH,
        }
    }

    #[test]
    fn shell_quote_neutralizes_hostile_tokens() {
        // Every shell metacharacter stays inert inside single quotes;
        // only `'` itself needs the close-escape-reopen idiom.
        let hostile = "a'b<c>d&e|f\\g$h`i`";
        assert_eq!(shell_quote(hostile), "'a'\\''b<c>d&e|f\\g$h`i`'");
        assert_eq!(shell_quote("plain-token_123"), "'plain-token_123'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("'"), "''\\'''");
    }

    #[test]
    fn preset_forwards_follows_the_toggles_in_fixed_order() {
        assert!(preset_forwards(false, false, false).is_empty());
        assert_eq!(
            preset_forwards(true, false, false),
            vec![GuestForward::ssh_loopback()]
        );
        assert_eq!(
            preset_forwards(false, true, false),
            vec![GuestForward::smb_lan()]
        );
        assert_eq!(
            preset_forwards(false, false, true),
            vec![GuestForward::screen_sharing_lan()]
        );
        // SSH, then SMB, then Screen Sharing, whatever subset is on.
        assert_eq!(
            preset_forwards(true, true, true),
            vec![
                GuestForward::ssh_loopback(),
                GuestForward::smb_lan(),
                GuestForward::screen_sharing_lan(),
            ]
        );
        assert_eq!(
            preset_forwards(true, false, true),
            vec![
                GuestForward::ssh_loopback(),
                GuestForward::screen_sharing_lan(),
            ]
        );
    }

    #[test]
    fn vm_form_rejects_a_non_numeric_disk_size() {
        let error = form_with_disk("bogus")
            .config()
            .expect_err("a non-numeric disk size must be refused");
        assert!(
            error.to_string().contains("invalid disk size"),
            "unexpected error wording: {error}"
        );
    }

    #[test]
    fn vm_config_carries_the_chosen_disk_size() {
        // The form parser path...
        assert_eq!(
            form_with_disk("64")
                .config()
                .expect("64 GiB form")
                .disk_size_gib,
            64
        );
        // ...and the Studio-level `vm_config()` the wizard gates on.
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.form.disk_size_gib = String::from("64");
        assert_eq!(vm_config(&studio).expect("vm config").disk_size_gib, 64);
    }

    /// An existing-disk VM config attaches no installer (the registration
    /// must not drag a `--installer` path that does not exist), and the
    /// creation job carries the import source.
    #[test]
    fn existing_disk_config_detaches_the_installer_and_the_job_carries_the_source() {
        let mut form = form_with_disk("128");
        form.existing_disk = true;
        let config = form.config().expect("existing-disk form");
        assert!(
            !config.installer_attached,
            "no installer rides an imported disk"
        );

        let (_root, mut studio) = crate::test_support::test_studio();
        studio.installer.kind = crate::InstallerKind::ExistingDisk;
        studio.installer.source = String::from("C:/disks/old.qcow2");
        studio.installed_engine_id = Some(String::from("win64-test-1"));
        assert!(
            !vm_config(&studio)
                .expect("studio existing-disk config")
                .installer_attached
        );
        let job = crate::vm_create_job(&studio).expect("create job");
        assert_eq!(
            job.disk_import.as_deref(),
            Some(std::path::Path::new("C:/disks/old.qcow2"))
        );

        // A normal kind carries no import source at all.
        studio.installer.kind = crate::InstallerKind::Online;
        let job = crate::vm_create_job(&studio).expect("create job");
        assert_eq!(job.disk_import, None);
    }

    /// Savers validate the whole saved config: a disk-controller change
    /// is refused while the installer is attached, and an out-of-range
    /// sizing is refused — both without rewriting `vm.toml`.
    #[test]
    fn vm_savers_refuse_without_writing_when_the_config_would_not_validate() {
        use super::{set_vm_disk_bus, set_vm_sizing};
        use reims_core::prelude::DiskBus;
        let (_root, mut studio) = crate::test_support::test_studio();
        let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let mut saved = VmConfig::new(studio.vm_name.clone());
        saved.installer_attached = true;
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");
        studio.vm_config = Some(saved.clone());

        let error = set_vm_disk_bus(&mut studio, DiskBus::SataLegacy)
            .expect_err("the disk bus must not move under an attached installer");
        assert!(
            error.to_string().contains("installer"),
            "refusal names the installer: {error}"
        );
        let on_disk =
            crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
        assert_eq!(on_disk, saved, "a refused disk-bus save writes nothing");

        let error = set_vm_sizing(&mut studio, 1, 4).expect_err("1 MiB of RAM must not validate");
        assert!(!error.to_string().is_empty());
        let on_disk =
            crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
        assert_eq!(on_disk, saved, "a refused sizing save writes nothing");

        // Once no installer is attached the same save goes through.
        let mut detached = saved.clone();
        detached.installer_attached = false;
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &detached).expect("saved vm");
        studio.vm_config = Some(detached);
        set_vm_disk_bus(&mut studio, DiskBus::SataLegacy).expect("sata save");
        let on_disk =
            crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
        assert_eq!(on_disk.disk_bus, DiskBus::SataLegacy);
        set_vm_sizing(&mut studio, 4096, 2).expect("sizing save");
        let on_disk =
            crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
        assert_eq!((on_disk.ram_mib, on_disk.vcpus), (4096, 2));
    }

    /// A suspended VM refuses a restart before anything is spawned: it must
    /// be resumed (or its snapshot discarded), never booted over.
    #[test]
    fn restart_refuses_a_suspended_vm() {
        use crate::vm::restart_vm_sync;
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "testvm");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join(crate::suspend::STATE_FILE), b"vmstate").expect("state");
        std::fs::write(ctl_dir.join(crate::suspend::META_FILE), b"{}").expect("meta");
        let job = crate::VmRestartJob {
            start: crate::VmStartJob {
                root: root.to_path_buf(),
                name: String::from("testvm"),
                engine_id: String::from("win64-master-test"),
                installer_kind: crate::InstallerKind::Online,
                gpu_select: String::new(),
                register: false,
            },
        };
        let error = restart_vm_sync(&job).expect_err("suspended restart must refuse");
        assert!(error.suspended, "{error}");
        assert!(!error.was_running && !error.stopped, "{error:?}");
    }

    #[test]
    fn xml_escape_escapes_ampersand_first() {
        let hostile = "a'b<c>d&e";
        assert_eq!(xml_escape(hostile), "a'b&lt;c&gt;d&amp;e");
        // `&` first: a pre-existing entity's ampersand is escaped, not
        // preserved, and escapes introduced afterwards are not doubled.
        assert_eq!(xml_escape("&lt;"), "&amp;lt;");
        assert_eq!(xml_escape("plain"), "plain");
    }
}
