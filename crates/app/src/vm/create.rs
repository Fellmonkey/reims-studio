//! VM creation and provisioning: capture the creation job,
//! write the new VM's config, create its system disk with
//! `qemu-img`, and the engine-capability/config readers the
//! lifecycle paths share. Split out of `vm.rs` (now
//! `vm/mod.rs`) by concern. `provision_vm`'s `reims-util` /
//! `qemu-img` spawns moved here verbatim from `vm.rs`.

use super::form::{VmForm, preset_forwards, studio_disk_kind};
use super::guest::{kexts_in_order, prepare_guest_agent};
use crate::AppError;
use crate::AppResult;
use crate::InstallerKind;
use crate::Studio;
use crate::VmCreateJob;
use crate::args::join_args;
use crate::fsutil;
use crate::host_setup;
use crate::host_setup::set_portable_env;
use crate::output;
use crate::suspend;
use reims_core::prelude::{DiskKind, EngineManifest, VmConfig, load_json, load_toml};
use reims_engine_mgr::Tool;
use reims_engine_mgr::engine_dir;
use reims_engine_mgr::tool;
use std::path::{Path, PathBuf};
use std::process::Command;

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

/// Whether an engine bundle advertises Windows native-AIO support in
/// its manifest: a non-default disk cache on Windows selects drive
/// options that path must honor, so registration refuses without it
/// (see `win32_native_aio_refusal` in `actions::ctl`).
pub(crate) fn engine_supports_win32_native_aio(root: &Path, engine_id: &str) -> bool {
    engine_has_capability(root, engine_id, "win32-native-aio")
}

/// Whether an engine bundle advertises host drag-in in its manifest: builds
/// carrying the `host-drop` capability report live drag events to the
/// launcher's host-drag endpoint (see `HOST_DRAG_URL_ENV` in `actions::ctl`).
pub(crate) fn engine_supports_host_drag(root: &Path, engine_id: &str) -> bool {
    engine_has_capability(root, engine_id, "host-drop")
}

/// Whether an engine bundle advertises the Stream display profile
/// (`window-stream`): headless `reims-vgpu` with QEMU VNC on
/// `display=gfx`. Only the manifest is authoritative: an older manifest
/// without the capability advertises `false`. The `reims-ctl start` flag
/// probe (`CtlClient::stream_start_supported`) is the second half of the
/// start gate.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by the Stream display profile start flow"
    )
)]
pub(crate) fn engine_supports_window_stream(root: &Path, engine_id: &str) -> bool {
    engine_has_capability(root, engine_id, "window-stream")
}

/// Hardware fingerprint of the current VM for suspend sealing and validation.
///
/// Derived from the VM contract (`vm.toml`), the same source the CLI reads,
/// so the GUI and `--cli vm suspend/resume` seal and validate the same
/// identity. The in-memory config is the fallback when the disk read fails,
/// and the editable form only when no contract exists at all.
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
    let config = read_vm_config(&studio.portable_root, &studio.vm.name)
        .ok()
        .or_else(|| studio.vm_config.clone())
        .or_else(|| crate::vm::form::vm_config(studio).ok());
    match config {
        Some(config) => suspend::SuspendExpectation::from_config(&config, engine_id, qemu_revision),
        None => suspend::SuspendExpectation {
            vm_name: studio.vm.name.clone(),
            ram_mib: studio.form.ram.trim().parse().unwrap_or(0),
            vcpus: studio.form.vcpus.trim().parse().unwrap_or(0),
            resolution: suspend::resolution_label(&studio.form.resolution),
            graphics: crate::vm::graphics_name(studio.form.graphics).to_owned(),
            disk_bus: crate::vm::disk_bus_name(studio.form.disk_bus).to_owned(),
            engine_id,
            qemu_revision,
            display_profile: reims_core::prelude::DisplayProfile::Window,
        },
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
/// shell-quoted string.
///
/// Current `reims-ctl` writes an array (`["-L", "D:/portable macOS/..."]`);
/// older records used a plain string. Reading only the string form silently
/// dropped the `-L` firmware path on resume, and QEMU then exited failing
/// to find its ROM files. The file is read through the same typed
/// `CtlVmConfig` model the registration check uses, so both shapes (and
/// their quoting rules) are decided in one place; the tokens are re-quoted
/// for the shell-grammar readers in the lifecycle.
pub(crate) fn read_extra_args(config_path: &Path) -> String {
    let Some(config) = crate::actions::ctl::CtlVmConfig::load(config_path) else {
        return String::new();
    };
    let Some(extra_args) = config.extra_args.as_ref() else {
        return String::new();
    };
    join_args(&extra_args.tokens())
}

/// A fresh bridge token: 128 random bits as 32 lowercase hex digits, the
/// spelling the GUI boot sequence has always generated (now shared with
/// headless `vm create`, which must mint per-VM tokens outside a Studio).
pub(crate) fn new_bridge_token() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Path of a VM's contract file.
pub(crate) fn vm_toml(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join("vm.toml")
}

/// The refusal text for a VM name whose `vms/<name>` folder is taken. Shared
/// by `vm_create_job`, `create_vm` and the CLI's `vm create` / `vm import`
/// preflight so all creation entry points answer identically.
pub(crate) fn existing_vm_message(name: &str) -> String {
    format!("a VM named {name} already exists (vms/{name})")
}

/// Whether `vms/<name>` is already occupied.
///
/// `symlink_metadata` also catches a dangling symlink at the path, which
/// `exists()` would report as absent and let `create_dir` fail with an
/// unhelpful I/O error instead of the duplicate-name refusal.
pub(crate) fn existing_vm_error(root: &Path, name: &str) -> Option<AppError> {
    root.join("vms")
        .join(name)
        .symlink_metadata()
        .is_ok()
        .then(|| AppError::Invalid(existing_vm_message(name)))
}

/// Atomically claims `vms/<name>` for a new VM.
///
/// `create_dir` claims the name in one filesystem operation, unlike an
/// `exists` check followed by `create_dir_all`: two concurrent creators
/// cannot both pass the check and then overwrite each other's `vm.toml`,
/// `bridge.token` or `autoinstall.json` (the pattern `vm_clone` uses).
fn claim_vm_dir(root: &Path, name: &str) -> AppResult<PathBuf> {
    let vm_dir = root.join("vms").join(name);
    if let Some(parent) = vm_dir.parent() {
        std::fs::create_dir_all(parent).map_err(AppError::io)?;
    }
    std::fs::create_dir(&vm_dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            AppError::Invalid(existing_vm_message(name))
        } else {
            AppError::io(error)
        }
    })?;
    Ok(vm_dir)
}

/// The refusal text for a custom storage folder that is already present.
fn storage_folder_exists_message(storage_dir: &Path) -> String {
    format!(
        "storage folder {} already exists; choose another folder",
        storage_dir.display()
    )
}

/// Atomically claims a custom storage folder for a new VM.
///
/// Any pre-existing entry is refused, including one left behind when a VM's
/// `vms/<name>` folder was removed by hand: adopting it could overwrite an
/// old `disk.qcow2` or `installer.img` from the previous VM.
fn claim_storage_dir(storage_dir: &Path) -> AppResult<()> {
    if let Some(parent) = storage_dir.parent() {
        std::fs::create_dir_all(parent).map_err(AppError::io)?;
    }
    std::fs::create_dir(storage_dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            AppError::Invalid(storage_folder_exists_message(storage_dir))
        } else {
            AppError::io(error)
        }
    })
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
    // Refuse a taken name before the wizard spawns its creation worker, so
    // the setup step shows the same error immediately without a spinner.
    if let Some(error) = existing_vm_error(&studio.portable_root, &studio.vm.name) {
        return Err(error);
    }
    let (disk_kind, raw_disk_path) = studio_disk_kind(studio);
    let storage_dir = studio.form.storage_dir_draft.trim();
    let storage_dir = (!storage_dir.is_empty()).then(|| storage_dir.to_owned());
    Ok(VmCreateJob {
        root: studio.portable_root.clone(),
        name: studio.vm.name.clone(),
        ram: studio.form.ram.clone(),
        vcpus: studio.form.vcpus.clone(),
        disk_size_gib: studio.form.disk_size_gib.clone(),
        resolution: studio.form.resolution.clone(),
        token: studio.bridge.token.clone(),
        bridge_port: studio.form.bridge_port.clone(),
        forwards: preset_forwards(
            studio.form.forward_ssh,
            studio.form.forward_smb,
            studio.form.forward_screen_sharing,
        ),
        network: studio.form.network_config(),
        autoinstall: studio.form.autoinstall_config(),
        provision: studio.form.provision_config(),
        // The password rides the job in memory only, exactly when the
        // intent is present; it is never part of the stored config.
        provision_password: studio
            .form
            .provision_config()
            .map(|_| studio.form.provision_password.clone()),
        lock_aspect_ratio: studio.form.lock_aspect_ratio,
        displays: studio.form.displays,
        auto_resolution: studio.form.auto_resolution,
        borderless: studio.form.borderless,
        drop_to_guest: studio.form.drop_to_guest,
        ime_bridge: studio.form.ime_bridge,
        guest_tools: studio.form.guest_tools,
        clipboard: studio.form.clipboard,
        keymap: studio.form.keymap.clone(),
        // The existing-disk source rides the job, not the config: the
        // import itself runs after creation (see `create_vm`). A raw
        // passthrough runs no import at all — its device is probed for
        // access instead (in `create_vm`).
        disk_import: (studio.installer.kind == InstallerKind::ExistingDisk
            && disk_kind != DiskKind::Raw)
            .then(|| PathBuf::from(studio.installer.source.trim()))
            .filter(|path| !path.as_os_str().is_empty()),
        audio: studio.form.audio,
        graphics: studio.form.graphics,
        disk_bus: studio.form.disk_bus,
        disk_extended_l2: studio.form.disk_extended_l2,
        disk_cache: studio.form.disk_cache,
        disk_kind,
        raw_disk_path,
        storage_dir,
        engine_id,
        locale: studio.locale.active,
    })
}

pub(crate) fn create_vm(job: &VmCreateJob) -> AppResult<VmConfig> {
    let mut config = VmForm {
        name: &job.name,
        ram: &job.ram,
        vcpus: &job.vcpus,
        disk_size_gib: &job.disk_size_gib,
        resolution: &job.resolution,
        forwards: &job.forwards,
        network: job.network.clone(),
        autoinstall: job.autoinstall.clone(),
        provision: job.provision.clone(),
        lock_aspect_ratio: job.lock_aspect_ratio,
        displays: job.displays,
        auto_resolution: job.auto_resolution,
        borderless: job.borderless,
        drop_to_guest: job.drop_to_guest,
        ime_bridge: job.ime_bridge,
        guest_tools: job.guest_tools,
        clipboard: job.clipboard,
        keymap: job.keymap.clone(),
        existing_disk: job.disk_import.is_some() || job.disk_kind == DiskKind::Raw,
        audio: job.audio,
        graphics: job.graphics,
        disk_bus: job.disk_bus,
        disk_extended_l2: job.disk_extended_l2,
        disk_cache: job.disk_cache,
        disk_kind: job.disk_kind,
        raw_disk_path: job.raw_disk_path.clone(),
        storage_dir: job.storage_dir.clone(),
        locale: job.locale,
    }
    .config()?;

    // A raw passthrough has no import to convert: probe that this
    // process may open the device read-write (what QEMU needs at first
    // start) before anything is written, so a privilege refusal lands
    // as a creation error instead of a first-boot exit.
    if config.disk_kind == DiskKind::Raw
        && let Some(device) = config.raw_disk_path.as_deref()
    {
        crate::disk::ensure_raw_device_accessible(Path::new(device)).map_err(AppError::Invalid)?;
    }

    // Hold the provision intent out of the first write: it lands in
    // vm.toml only once its image exists (see below).
    let provision_intent = config.provision.take();

    if let Some(error) = crate::vm_paths::storage_location_error(&job.root, &config.name, &config) {
        return Err(AppError::Invalid(error));
    }
    // All name and storage collisions are refused before anything is
    // created, so an existing VM's `vm.toml`, `bridge.token`, OpenCore image
    // and `autoinstall.json` checkpoint stay byte-for-byte untouched.
    if let Some(error) = existing_vm_error(&job.root, &config.name) {
        return Err(error);
    }
    let storage_dir = crate::vm_paths::storage_dir(&job.root, &config.name, &config);
    let custom_storage = storage_dir != job.root.join("vms").join(&config.name);
    if custom_storage && storage_dir.symlink_metadata().is_ok() {
        return Err(AppError::Invalid(storage_folder_exists_message(
            &storage_dir,
        )));
    }
    let vm_dir = claim_vm_dir(&job.root, &config.name)?;
    // The port is computed before creation (pure) and persisted only now
    // that `vms/<name>` is claimed, so a preflight cannot create the folder
    // and trip the duplicate-VM guard.
    let bridge_port = crate::bridge_port_for(&job.root, &config.name);
    crate::settings::persist_bridge_port(&job.root, &config.name, bridge_port);
    if custom_storage && let Err(error) = claim_storage_dir(&storage_dir) {
        // Do not leave an empty VM folder that would block the next attempt.
        let _ = std::fs::remove_dir(&vm_dir);
        return Err(error);
    }
    fsutil::write_toml(&vm_dir.join("vm.toml"), &config)?;
    // The bridge token is written here so the install step can inject it into
    // the guest LaunchAgent later. Owner-only: it is a bearer credential.
    fsutil::write_atomic_private(&vm_dir.join("bridge.token"), job.token.as_bytes())
        .map_err(AppError::io)?;
    // With an existing-disk import the system disk arrives after
    // provisioning (the import renames it into place), so provisioning
    // must not create a fresh placeholder disk first; a raw VM never
    // gets a placeholder either (its disk is the host device).
    provision_vm(
        &job.root,
        &job.engine_id,
        &config,
        job.locale,
        job.disk_import.is_none() && config.disk_kind != DiskKind::Raw,
    )?;
    let network_mode = reims_core::contracts::effective_network_config(&config).mode;
    // Offline provisioning: build the REIMSPROV image now that the VM
    // skeleton exists. The intent was taken out of `config` before the
    // first write, so a generation failure leaves no dangling
    // `[provision]` section; on success the section (state Staged, no
    // password, no hash) is written back. The password comes only from
    // the in-memory job and is never logged or put in argv.
    if let Some(stored) = provision_intent {
        let password = job.provision_password.clone().unwrap_or_default();
        let appearance = match stored.appearance {
            reims_core::contracts::ProvisionAppearance::Auto => {
                crate::provision::ProvisionAppearance::Auto
            }
            reims_core::contracts::ProvisionAppearance::Light => {
                crate::provision::ProvisionAppearance::Light
            }
            reims_core::contracts::ProvisionAppearance::Dark => {
                crate::provision::ProvisionAppearance::Dark
            }
        };
        // The guest agent rides the same image: the provision script
        // runs as root before first boot and installs the LaunchAgent,
        // so nothing is typed into the guest session later. A build
        // without the embedded macOS binaries (or without a token)
        // yields none and the image stays account-only.
        let guest_agent = crate::provision::guest_agent_for_provision(
            &stored.account_name,
            &job.token,
            bridge_port,
            reims_core::contracts::effective_clipboard_policy(&config)
                .limits
                .max_text_bytes,
            network_mode,
        );
        crate::provision::build_provision_image(
            &vm_dir,
            crate::provision::ProvisionConfig {
                full_name: stored.full_name.clone(),
                account_name: stored.account_name.clone(),
                password,
                appearance,
                sla_accepted: stored.sla_accepted,
            },
            guest_agent.as_ref(),
        )
        .map_err(|error| AppError::Invalid(error.to_string()))?;
        config.provision = Some(stored);
        fsutil::write_toml(&vm_dir.join("vm.toml"), &config)?;
    } else if config.autoinstall.is_some() && super::guest::missing_guest_binaries().is_empty() {
        // Every autoinstall VM stages the account-free root-daemon payload,
        // even when guest tools start switched off: the root conf carries no
        // `enabled=false` and the bridge refuses `/tools` and `/bootstrap`
        // with 403 while off. Turning the switch on later therefore
        // activates the installed root daemon automatically, with no manual
        // bootstrap command or manual launchd load.
        if let Some(guest_agent) =
            crate::provision::tools_only_for_provision(&job.token, bridge_port, network_mode)
        {
            crate::provision::build_tools_provision_image(&vm_dir, &guest_agent)
                .map_err(|error| AppError::Invalid(error.to_string()))?;
        }
    }
    // A build without the embedded macOS guest binaries still creates and
    // runs the VM (they are placeholders in dev/CI builds): the agent can be
    // installed later from a release build, so the share scripts are
    // best-effort here while an explicit reinstall still refuses.
    if super::guest::missing_guest_binaries().is_empty() {
        prepare_guest_agent(
            &job.root,
            &config.name,
            &job.token,
            &bridge_port.to_string(),
            reims_core::contracts::effective_clipboard_policy(&config)
                .limits
                .max_text_bytes,
            reims_core::contracts::effective_network_config(&config).mode,
            config.guest_tools,
        )?;
    }
    Ok(config)
}

/// The `qemu-img create` argv for a fresh thin system disk of `gib` GiB:
/// the pure spelling of the creation step in [`provision_vm`], pinned by a
/// unit test (as `plan_registration` pins the `reims-ctl create` argv).
#[must_use]
#[allow(
    dead_code,
    reason = "kept as the no-preference spelling pinned by provision_tests; provisioning uses the _with_l2 form"
)]
pub(crate) fn disk_create_args(disk: &Path, gib: u64) -> Vec<String> {
    disk_create_args_with_l2(disk, gib, false)
}

/// [`disk_create_args`] with the extended-L2 preference: on, the create
/// carries `-o extended_l2=on` (a fresh image is compat 1.1 by default,
/// so no compat upgrade rides along).
#[must_use]
pub(crate) fn disk_create_args_with_l2(disk: &Path, gib: u64, extended_l2: bool) -> Vec<String> {
    let mut arguments = vec![
        String::from("create"),
        String::from("-f"),
        String::from("qcow2"),
    ];
    if extended_l2 {
        arguments.push(String::from("-o"));
        arguments.push(String::from("extended_l2=on"));
    }
    arguments.push(disk.to_string_lossy().into_owned());
    arguments.push(format!("{gib}G"));
    arguments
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
        let output = reims_platform::run_bounded_output_command(
            &mut command,
            crate::installer::BUNDLED_TOOL_TIMEOUT,
        )
        .map_err(|error| {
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
    // here at all - the import renames its converted disk into place next.
    let disk = crate::vm_paths::disk_path(root, &config.name, config);
    // A raw-passthrough VM's system disk is the host device: never mint
    // an image for it, whatever the caller asked to create.
    if disk.exists() || !create_disk || config.disk_kind == DiskKind::Raw {
        return Ok(());
    }
    if let Some(parent) = disk.parent() {
        std::fs::create_dir_all(parent).map_err(AppError::io)?;
    }
    let img = tool(root, engine_id, Tool::QemuImg);
    if img.is_file() {
        let mut command = Command::new(&img);
        host_setup::no_console_window(&mut command);
        let output = reims_platform::run_bounded_output_command(
            command.args(disk_create_args_with_l2(
                &disk,
                config.disk_size_gib,
                config.disk_extended_l2,
            )),
            crate::installer::BUNDLED_TOOL_TIMEOUT,
        )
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
