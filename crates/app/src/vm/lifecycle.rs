//! VM lifecycle on worker threads: start (registration plus
//! provision-drive sync), resume of a suspended VM, and
//! restart. Split out of `vm.rs` (now `vm/mod.rs`) by concern.

use super::create::{read_extra_args, read_vm_config, with_share_path};
use super::network::{
    NetworkSessionToken, close_network_session_if, ensure_network_mgmt_mac, open_network_session,
};
use crate::CtlClient;
use crate::InstallerKind;
use crate::Message;
use crate::Studio;
use crate::args::{join_args, merge_incoming_defer, split_args};
use crate::suspend;
use iced::Task;
use reims_core::contracts::HiDpi;
use reims_core::prelude::{
    VmConfig, effective_network_config, effective_resolution, resolution_setting,
};
use reims_engine_mgr::Tool;
use reims_engine_mgr::tool;
use std::path::{Path, PathBuf};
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
    start_vm_sync_with_view(job, None)
}

/// Starts the VM in the Stream display profile even when its saved
/// `default_view_mode` is Window (the one-shot `stream start` override).
pub(crate) fn start_vm_stream_sync(
    job: &VmStartJob,
    view: reims_core::prelude::StreamView,
) -> Result<VmConfig, String> {
    start_vm_sync_with_view(job, Some(view))
}

fn start_vm_sync_with_view(
    job: &VmStartJob,
    stream_view_override: Option<reims_core::prelude::StreamView>,
) -> Result<VmConfig, String> {
    // The x86_64 engine path is the only VM path the launcher starts itself;
    // an ARM host runs arm64 macOS VMs through reims-ctl instead.
    super::ensure_x86_64_vm_host(super::x86_64_vm_supported())?;
    let client = CtlClient::at(&job.root, &job.engine_id);
    let mut config = read_vm_config(&job.root, &job.name).map_err(|error| error.to_string())?;
    // Bridge/off modes need a stable management MAC in the owned
    // registration fragments: mint and persist it at the first such
    // start (before the stale check and registration read it), never
    // in `VmConfig::new`. NAT configs are untouched.
    ensure_network_mgmt_mac(&job.root, &job.name, &mut config)?;
    // The Stream display profile is the saved preference or the one-shot
    // override. A missing engine capability refuses before any registration
    // mutation, with no silent fallback to the Window profile.
    let stream_view = stream_view_override.or_else(|| config.default_view_mode.stream_view());
    if stream_view.is_some() {
        crate::stream_session::ensure_stream_supported(&job.root, &job.engine_id)?;
    }
    // A VM whose disk clone overlays back onto must not boot: starts would
    // write into the shared backing image and diverge it from the clones.
    // Checked before any registration or start mutation.
    crate::vm_clone::ensure_not_backing_parent(
        &job.root,
        &crate::disk::vm_disk_path(&job.root, &job.name, &config),
        &tool(&job.root, &job.engine_id, Tool::QemuImg),
    )?;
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
    let expected_disk = crate::disk::vm_disk_path(&job.root, &job.name, &config)
        .to_string_lossy()
        .into_owned();
    let start_network = effective_network_config(&start_config);
    let network_sockets = crate::actions::ctl::network_socket_paths(&job.root, &job.name);
    let network_fragments =
        crate::actions::ctl::owned_network_fragments(&start_config, &network_sockets);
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
                disk_cache: start_config.disk_cache,
                expected_disk: &expected_disk,
                usb_devices: &config.usb_devices,
                network_mode: start_network.mode,
                network_mgmt_mac: start_network.mgmt_mac.as_deref(),
                network_fragments: &network_fragments,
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
    // Provision sync MUST run strictly after registration and before
    // start: `register` recreates the registration, resetting
    // `extra_args` to just `-L`, so a provision merge issued before
    // register would be silently lost. (The packetbridge session
    // still opens below, before `client.start`.)
    sync_provision_args(&client, &job.root, &job.name, &config)?;
    // A shape registered above needs no env at start; only a pre-shape
    // bundle gets the legacy switch (see `legacy_aspect_lock_env`).
    let set_legacy_aspect_lock_env =
        crate::actions::ctl::legacy_aspect_lock_env(&config, shape_supported);
    // Bridge/off: bind the packetbridge listeners *before* QEMU starts
    // (its chardevs connect as clients), and refuse here — before any
    // QEMU process exists — when the capture driver or the uplink cannot open. A
    // failed start closes the just-opened session again, by its token:
    // a newer start's session must survive this one's failure.
    let network_token = open_network_session(&job.root, &job.name, &start_config)?;
    let start_result = match stream_view {
        Some(view) => {
            crate::stream_session::start_vm_stream(&client, &job.root, &job.name, &config, view)
        }
        None => client
            .start(&job.name, set_legacy_aspect_lock_env)
            .map_err(|error| error.to_string()),
    };
    if let Err(error) = start_result {
        close_network_session_if(&job.name, network_token);
        return Err(error);
    }
    // Launcher-owned runtime record (pid, engine, start time) for cold
    // adoption by a later launcher session; best effort, never fails a
    // start that already succeeded.
    super::record_runtime_started(&job.root, &job.name, &job.engine_id);
    Ok(config)
}

/// Syncs the REIMSPROV provision drive into the registration's
/// `extra_args` for one cold start, by the generator's decision table
/// ([`crate::provision::provision_attach_decision`]).
///
/// Called from [`start_vm_sync`] strictly after registration and
/// before start (see the call site: register resets `extra_args`, so
/// an earlier merge would be lost). Recovery detection is always
/// `false` on an ordinary start — the Recovery script is run by the
/// user by hand, and the attach still happens then because the
/// installer is attached on that boot or the staged marker is still
/// unconsumed (the decision table's other two attach conditions).
///
/// Attach merges the drive/device pair into the current `extra_args`
/// (read back through [`read_extra_args`], written through
/// `set_extra_args`) and consumes the one-shot staged marker when the
/// staged marker alone caused the attach (no installer attached):
/// that boot is the image's first installed-system boot, and keeping
/// the marker would re-attach (and never wipe) on every later boot.
/// StripAndWipe strips the pair and securely wipes the image; when the
/// wipe succeeds, `record_wiped` rewrites the stored
/// `[provision]` state to `Wiped` in `vm.toml` (through
/// `apply_vm_update`), so `vm provision --status` stops reporting a
/// long-gone image as "staged (image missing)" forever. A wipe that
/// cannot finish (locked image) is recorded by the generator's
/// wipe-pending marker, leaves the stored state untouched, and never
/// blocks the start — the image simply was not attached this boot.
/// Noop strips stale provision args only when no image exists and the
/// args still name one.
///
/// `read`/`set` are the registration accessors, injected so the sync
/// logic is unit-testable without a `reims-ctl` registration;
/// `record_wiped` is the same seam for the `vm.toml` rewrite. Its
/// failure is best-effort (a bookkeeping write must not block a start
/// whose provision drive is already stripped) and is ignored here.
pub(super) fn sync_provision_args_with(
    vm_dir: &Path,
    installer_attached: bool,
    read_extra_args: &dyn Fn() -> String,
    set_extra_args: &dyn Fn(&str) -> Result<(), String>,
    record_wiped: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    use crate::provision::ProvisionAttachDecision;

    let has_image = crate::provision::has_provision_image(vm_dir);
    let staged = crate::provision::has_provision_staged_marker(vm_dir);
    let wipe_pending = crate::provision::has_provision_wipe_pending(vm_dir);
    let decision = crate::provision::provision_attach_decision(
        has_image,
        installer_attached,
        false,
        staged,
        wipe_pending,
    );
    match decision {
        ProvisionAttachDecision::Attach => {
            let current = split_args(&read_extra_args());
            let merged = crate::provision::merge_provision_args(
                &current,
                &crate::provision::provision_image_path(vm_dir),
            );
            if merged != current {
                set_extra_args(&join_args(&merged))?;
            }
            if staged && !installer_attached {
                crate::provision::clear_provision_staged_marker(vm_dir);
            }
        }
        ProvisionAttachDecision::StripAndWipe => {
            let current = split_args(&read_extra_args());
            let stripped = crate::provision::strip_provision_args(&current);
            if stripped != current {
                set_extra_args(&join_args(&stripped))?;
            }
            // Best-effort by design: a locked image stays on disk with
            // the wipe-pending marker (never re-attached) instead of
            // blocking a start that no longer references it. Only a
            // wipe that actually finished (removed, already absent, or
            // a symlink unlinked without following it) earns the
            // `Wiped` rewrite; `WipePending` and errors keep the
            // stored state as it was.
            let wiped = crate::provision::secure_remove_provision_image(vm_dir);
            if matches!(
                wiped,
                Ok(crate::provision::SecureRemoveOutcome::Removed
                    | crate::provision::SecureRemoveOutcome::AlreadyAbsent
                    | crate::provision::SecureRemoveOutcome::SymlinkUnlinked)
            ) {
                let _ = record_wiped();
            }
        }
        ProvisionAttachDecision::Noop => {
            if !has_image {
                let current = split_args(&read_extra_args());
                let stripped = crate::provision::strip_provision_args(&current);
                if stripped != current {
                    set_extra_args(&join_args(&stripped))?;
                }
            }
        }
    }
    Ok(())
}

/// [`sync_provision_args_with`] against the live registration in
/// `reims-ctl`'s folder for `name` under `root`. The caller
/// ([`start_vm_sync`]) guarantees the ordering: after `register`,
/// before `start`.
///
/// # Errors
///
/// Returns the `reims-ctl set --extra-args` failure text when an
/// attach/strip write is refused (starting anyway would boot with a
/// stale or missing provision drive). A pending image wipe is *not*
/// an error here (see [`sync_provision_args_with`]).
fn sync_provision_args(
    client: &CtlClient,
    root: &Path,
    name: &str,
    config: &VmConfig,
) -> Result<(), String> {
    let vm_dir = reims_engine_mgr::vm_dir(root, name);
    let ctl_config = crate::actions::ctl::ctl_vm_dir(root, name).join("vm.toml");
    let name = name.to_owned();
    let root = root.to_path_buf();
    sync_provision_args_with(
        &vm_dir,
        config.installer_attached,
        &|| read_extra_args(&ctl_config),
        &|args| {
            client
                .set_extra_args(&name, args)
                .map_err(|error| error.to_string())
        },
        &|| {
            super::apply_vm_update(&root, &name, |config| {
                if let Some(stored) = config.provision.as_mut() {
                    stored.state = reims_core::contracts::ProvisionState::Wiped;
                }
            })
            .map(|_| ())
        },
    )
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
        name: studio.vm.name.clone(),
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
    let config = crate::read_vm_config(&studio.portable_root, &studio.vm.name)
        .ok()
        .or_else(|| studio.vm_config.clone())
        .or_else(|| crate::vm::vm_config(studio).ok());
    let dst_dir = config.as_ref().map_or_else(
        || studio.portable_root.join("vms").join(&studio.vm.name),
        |config| crate::vm_paths::storage_dir(&studio.portable_root, &studio.vm.name, config),
    );
    let enable_extended_l2 = studio.form.disk_extended_l2;
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::import_disk_with_l2(
                    &img,
                    &src,
                    &dst_dir,
                    &progress,
                    &cancel,
                    enable_extended_l2,
                    locale,
                )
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

/// What one adoption probe produced: the adopted start time, and the
/// operator-facing note when an existing runtime record refused adoption
/// (unreadable, corrupt, or written by a newer launcher).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AdoptionOutcome {
    /// Backdated start instant of the adopted QEMU, when it was adopted.
    pub(crate) started_at: Option<std::time::Instant>,
    /// Why an existing record refused adoption, for the log.
    pub(crate) notice: Option<String>,
}

/// The engine adoption compares a runtime record against: the VM's own
/// recorded engine while its bundle is present, else the launcher's
/// installed engine. Boot, tick and pipe all read this one helper so the
/// three doors can never disagree about whose QEMU a record describes.
pub(crate) fn adoption_engine_id(
    root: &Path,
    vm_name: &str,
    installed_engine_id: Option<&str>,
) -> Option<String> {
    crate::catalog::recorded_engine_id(root, vm_name)
        .or_else(|| installed_engine_id.map(str::to_owned))
}

/// When a still-running QEMU from a previous launcher session started, for
/// adoption: the runtime record proves which process and engine launched
/// it, and the OS creation time restores real uptime instead of claiming
/// "just now".
pub(crate) fn adopted_vm_started_at(
    root: &Path,
    name: &str,
    current_engine: Option<&str>,
) -> AdoptionOutcome {
    adopted_vm_started_at_with(
        root,
        name,
        current_engine,
        &reims_platform::qemu_process_is_alive,
    )
}

/// [`adopted_vm_started_at`] with the liveness probe injected, so the
/// pidfile reading is testable without a real QEMU process (the platform
/// probe also matches the process name, which no test process can be).
///
/// The launcher-owned runtime record is consulted first: it proves which
/// process (pid and start time) and engine launched the live QEMU. A
/// record from a dead or reused pid is cleaned up; another engine's or an
/// unreadable one refuses adoption; only a VM with no record at all falls
/// back to the legacy pidfile signal.
pub(crate) fn adopted_vm_started_at_with(
    root: &Path,
    name: &str,
    current_engine: Option<&str>,
    qemu_alive: &dyn Fn(u32) -> bool,
) -> AdoptionOutcome {
    match super::probe_runtime_record(
        root,
        name,
        current_engine,
        qemu_alive,
        &super::process_created_unix,
    ) {
        super::Adoption::Adopted { started_at, .. } => AdoptionOutcome {
            started_at: Some(started_at),
            notice: None,
        },
        super::Adoption::Unreadable { reason } => AdoptionOutcome {
            started_at: None,
            notice: Some(format!(
                "VM {name}: refusing adoption, the runtime record is unusable: {reason}"
            )),
        },
        super::Adoption::StalePid | super::Adoption::EngineMismatch => AdoptionOutcome {
            started_at: None,
            notice: None,
        },
        super::Adoption::NoRecord => AdoptionOutcome {
            started_at: legacy_adopted_vm_started_at(
                &crate::actions::ctl::ctl_vm_dir(root, name),
                qemu_alive,
            ),
            notice: None,
        },
    }
}

/// The pre-runtime-record adoption signal: a live pid in `qemu.pid`.
fn legacy_adopted_vm_started_at(
    ctl_dir: &Path,
    qemu_alive: &dyn Fn(u32) -> bool,
) -> Option<std::time::Instant> {
    let pid: u32 = std::fs::read_to_string(ctl_dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !qemu_alive(pid) {
        return None;
    }
    let started = reims_platform::process_created_at(pid)
        .and_then(|created| std::time::SystemTime::now().duration_since(created).ok())
        .and_then(|elapsed| std::time::Instant::now().checked_sub(elapsed))
        .unwrap_or_else(std::time::Instant::now);
    Some(started)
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

/// Cleanup after a failed incoming start: stop QEMU (best effort), then
/// close this resume's own network session by token.
///
/// [`stop_failed_incoming`] returns early when the QMP quit works, so
/// `client.stop` (and the session close it performs) may never run: the
/// token close is the backstop that keeps a failed resume's listeners
/// from outliving its QEMU. The stop detail, if any, is passed through for
/// the caller to append to the primary error.
fn finish_failed_incoming(
    name: &str,
    token: Option<NetworkSessionToken>,
    stop: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let detail = stop();
    if let Some(token) = token {
        close_network_session_if(name, token);
    }
    detail
}

/// The disk a resume opens: the VM's system disk (raw passthrough or
/// image), resolved through the same open seam a start uses
/// ([`crate::disk::vm_disk_path`]), so an interrupted compaction swap is
/// recovered before the resume touches the disk.
fn resume_disk_path(root: &Path, name: &str) -> PathBuf {
    // An unreadable config keeps the historical image-path fallback; the
    // recovery seam still runs because `vm_disk_path` owns it.
    let config = read_vm_config(root, name).unwrap_or_else(|_| VmConfig::new(name));
    crate::disk::vm_disk_path(root, name, &config)
}

/// Restores a suspended VM: validates the sealed pair, starts QEMU paused
/// with `-incoming defer`, restores the original extra arguments, migrates
/// the saved state in over QMP and continues the guest, off the UI thread.
///
/// The snapshot files are consumed only after the guest runs again, so a
/// failed resume can be retried.
pub(crate) fn resume_vm_sync(job: &VmResumeJob) -> Result<(), String> {
    // Defense in depth, as in start: a backing parent must not come back
    // to life over disks its clones still read.
    crate::vm_clone::ensure_not_backing_parent(
        &job.root,
        &resume_disk_path(&job.root, &job.name),
        &tool(&job.root, &job.engine_id, Tool::QemuImg),
    )?;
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
    // Bridge/off: reopen the packetbridge session before the incoming
    // start (a suspend sealed while it was up, or this session never
    // opened it): QEMU's chardevs connect as clients at launch, and an
    // unavailable capture driver is refused here, before QEMU exists.
    // The token keeps this resume's failure paths from closing a newer
    // start's session.
    let network_token = match read_vm_config(&job.root, &job.name) {
        Ok(config) => Some(open_network_session(&job.root, &job.name, &config)?),
        Err(_) => None,
    };
    let incoming_args = merge_incoming_defer(&original_args);
    if let Err(error) = client.set_extra_args(&job.name, &incoming_args) {
        if let Some(token) = network_token {
            close_network_session_if(&job.name, token);
        }
        return Err(error.to_string());
    }
    let start_result = client.start(&job.name, set_legacy_aspect_lock_env);
    let restore_result = client.set_extra_args(&job.name, &original_args);
    let tr = crate::i18n::Translator::new(job.locale);
    // A failed cleanup never replaces the primary resume error; when both
    // the QMP quit and the `reims-ctl stop` fallback fail, its detail is
    // appended so the still-running QEMU is visible in the reported error.
    // The token close inside also covers the case where the quit succeeds
    // and `client.stop` never runs.
    let with_cleanup = |primary: String| -> String {
        match finish_failed_incoming(&job.name, network_token, || {
            stop_failed_incoming(&client, &job.name, &socket)
        }) {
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
    // The resumed guest is a running QEMU again: refresh the cold-adoption
    // record so a launcher restart can still re-attach to it.
    super::record_runtime_started(&job.root, &job.name, &job.engine_id);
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

#[cfg(test)]
mod tests {
    use super::finish_failed_incoming;
    use reims_core::prelude::{NetworkConfig, NetworkMode, VmConfig};

    fn off_mode_config(name: &str) -> VmConfig {
        let mut config = VmConfig::new(name);
        config.set_network_config(NetworkConfig {
            mode: NetworkMode::Off,
            uplink_guid: None,
            uplink_name: None,
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });
        config
    }

    /// A failed incoming start whose QMP quit succeeds gets no
    /// `client.stop` (and thus no session close from it): the token close
    /// inside the cleanup must still release the listeners.
    #[test]
    fn a_failed_incoming_start_closes_its_network_session_when_the_quit_succeeds() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let name = "failed-incoming-session";
        let config = off_mode_config(name);
        let token = crate::vm::network::open_network_session(root, name, &config).expect("session");
        assert!(
            crate::vm::network::installed_session_is_current(name, token.0),
            "the session is installed before the failure"
        );

        // `|| None` is the quit-succeeded path: `stop_failed_incoming`
        // returns without running `client.stop`.
        let detail = finish_failed_incoming(name, Some(token), || None);

        assert_eq!(detail, None);
        assert!(
            !crate::vm::network::installed_session_is_current(name, token.0),
            "the token close released the session"
        );
    }

    /// The stop detail still reaches the caller's error.
    #[test]
    fn a_failed_incoming_start_keeps_the_stop_detail() {
        let detail = finish_failed_incoming("no-session", None, || Some(String::from("boom")));
        assert_eq!(detail.as_deref(), Some("boom"));
    }

    /// The resume path resolves its disk through the same open seam as a
    /// start: a compaction crash between the two renames restores the
    /// original from `.compact.bak` before the resume touches the disk.
    #[test]
    fn resume_disk_path_restores_an_interrupted_compact_backup() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let name = "resume-vm";
        let vm_dir = reims_engine_mgr::vm_dir(root, name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let disk = vm_dir.join("disk.qcow2");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        std::fs::write(&backup, b"original").expect("backup");
        std::fs::write(
            crate::fsutil::sibling_path(&disk, "compact.json"),
            br#"{"state":"prepared","created_unix":0}"#,
        )
        .expect("journal");

        let resolved = super::resume_disk_path(root, name);

        assert_eq!(resolved, disk);
        assert_eq!(std::fs::read(&disk).expect("restored disk"), b"original");
        assert!(!backup.exists(), "the backup was consumed");
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.json").exists(),
            "journal cleared"
        );
    }
}
