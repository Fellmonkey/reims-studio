use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use reims_core::prelude::{DiskBus, GraphicsMode, VmConfig};
use reims_engine_mgr::{Tool, tool};
use serde_json::{Value, json};

use super::super::{CmdOutcome, Flags};
use super::args::{
    CREATE_USAGE, DEFAULT_MACOS_VERSION, GIB_BYTES, IMPORT_USAGE, InstallerPlan, parse_create_args,
    parse_import_args, resolve_name,
};
use super::sizing::{
    HostDefaults, RegisterVm, ResolvedSizing, ToolResolver, bundle_tool, check_macos_installable,
    disk_space_warning, host_defaults, host_limit_failure, preflight_engine, preflight_engine_with,
    resolve_sizing, validate_sizing,
};

/// The creation job for one resolved sizing, with the wizard's first-run
/// preset defaults for the fields the CLI does not expose (the GUI sees
/// the same VM the wizard would have made). `create_vm` re-parses the
/// string fields through `VmForm::config`, so the job and a wizard
/// creation cannot drift.
#[expect(
    clippy::too_many_arguments,
    reason = "one flat builder for the CLI's independent create flags, kept beside their parsing"
)]
pub(super) fn build_create_job(
    root: &Path,
    name: &str,
    sizing: &ResolvedSizing,
    forwards: (bool, bool, bool),
    bridge_port: u16,
    disk_import: Option<PathBuf>,
    engine_id: &str,
    guest_tools: bool,
    storage_dir: Option<String>,
) -> crate::VmCreateJob {
    crate::VmCreateJob {
        root: root.to_path_buf(),
        name: name.to_owned(),
        ram: sizing.ram_mib.to_string(),
        vcpus: sizing.vcpus.to_string(),
        disk_size_gib: sizing.disk_size_gib.to_string(),
        resolution: format!("{}x{}", sizing.resolution.width, sizing.resolution.height),
        token: crate::vm::new_bridge_token(),
        bridge_port: bridge_port.to_string(),
        forwards: crate::vm::preset_forwards(forwards.0, forwards.1, forwards.2),
        // Headless creation never asks for bridge networking.
        network: reims_core::contracts::NetworkConfig::nat(),
        // Headless creation never asks for the unattended install.
        autoinstall: None,
        // ...nor for offline provisioning (the dedicated
        // `vm provision` command stages an image on an existing VM).
        provision: None,
        provision_password: None,
        lock_aspect_ratio: true,
        displays: sizing.displays,
        auto_resolution: !sizing.resolution_explicit,
        borderless: false,
        drop_to_guest: false,
        ime_bridge: false,
        guest_tools,
        clipboard: reims_core::prelude::ClipboardPolicy::from_legacy_files_enabled(true),
        keymap: reims_core::prelude::KeymapConfig::raw(),
        disk_import,
        audio: sizing.audio,
        graphics: sizing.graphics,
        disk_bus: sizing.disk_bus,
        disk_extended_l2: false,
        disk_cache: reims_core::contracts::DiskCache::Default,
        disk_kind: reims_core::contracts::DiskKind::Image,
        raw_disk_path: None,
        storage_dir,
        engine_id: engine_id.to_owned(),
        locale: crate::i18n::Locale::ENGLISH,
    }
}

pub(crate) fn graphics_name(graphics: GraphicsMode) -> &'static str {
    crate::vm::graphics_name(graphics)
}

pub(crate) fn disk_bus_name(bus: DiskBus) -> &'static str {
    crate::vm::disk_bus_name(bus)
}

fn sizing_json(sizing: &ResolvedSizing) -> Value {
    json!({
        "ram_mib": sizing.ram_mib,
        "vcpus": sizing.vcpus,
        "disk_size_gib": sizing.disk_size_gib,
        "resolution": format!("{}x{}", sizing.resolution.width, sizing.resolution.height),
        "displays": sizing.displays,
        "graphics": graphics_name(sizing.graphics),
        "disk_bus": disk_bus_name(sizing.disk_bus),
        "audio": sizing.audio,
    })
}

fn stage_failure(
    name: &str,
    stage: &str,
    created: bool,
    registered: bool,
    installer_ready: bool,
    error: String,
    extra: Value,
) -> CmdOutcome {
    let mut data = json!({
        "error": error.clone(),
        "created": created,
        "registered": registered,
        "installer_ready": installer_ready,
        "name": name,
        "stage": stage,
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut data, extra) {
        base.extend(extra);
    }
    CmdOutcome::fail_with(data, error)
}

fn register_vm(
    root: &Path,
    name: &str,
    engine_id: &str,
    offline: bool,
    gpu_select: &str,
) -> Result<(), String> {
    let config = crate::read_vm_config(root, name).map_err(|error| error.to_string())?;
    crate::actions::CtlClient::at(root.to_path_buf(), engine_id.to_owned())
        .register(&config, offline, gpu_select)
        .map_err(|error| error.to_string())
}

fn start_created_vm(
    root: &Path,
    name: &str,
    engine_id: &str,
    plan: &InstallerPlan,
    gpu_select: &str,
) -> Result<(), String> {
    let installer_kind = match plan {
        InstallerPlan::Offline => crate::InstallerKind::Offline,
        InstallerPlan::Custom(_) => crate::InstallerKind::Custom,
        _ => crate::InstallerKind::Online,
    };
    crate::start_vm_sync(&crate::VmStartJob {
        root: root.to_path_buf(),
        name: name.to_owned(),
        engine_id: engine_id.to_owned(),
        installer_kind,
        gpu_select: gpu_select.to_owned(),
        register: true,
    })
    .map(|_| ())
}

fn prepare_installer(
    root: &Path,
    name: &str,
    engine_id: &str,
    plan: &InstallerPlan,
    macos_version: &str,
    config: &VmConfig,
) -> Result<(), String> {
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let util = tool(root, engine_id, Tool::ReimsUtil);
    let img = tool(root, engine_id, Tool::QemuImg);
    let done = Arc::new(AtomicU64::new(0));
    let total = Arc::new(AtomicU64::new(0));
    let custom = match plan {
        InstallerPlan::Custom(path) => path.to_string_lossy().into_owned(),
        _ => String::new(),
    };
    let kind = match plan {
        InstallerPlan::Online => crate::InstallerKind::Online,
        InstallerPlan::Offline => crate::InstallerKind::Offline,
        InstallerPlan::Custom(_) => crate::InstallerKind::Custom,
        InstallerPlan::Skip => crate::InstallerKind::Online,
    };
    let installers = crate::vm_paths::installers_dir(root, name, config);
    let installer_dir = crate::vm_paths::storage_dir(root, name, config);
    crate::installer::prepare_installer_sync(crate::installer::InstallerJob {
        util: &util,
        img: &img,
        kind,
        version: &crate::installer::installer_version(macos_version),
        full_version: macos_version,
        custom: &custom,
        portable_root: root,
        installers: &installers,
        installer_dir: &installer_dir,
        done: &done,
        total: &total,
        tr: &tr,
    })
}

// ---------------------------------------------------------------------
// vm create outcome
// ---------------------------------------------------------------------

pub(crate) fn vm_create_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    vm_create_outcome_inner(root, args, flags, host_defaults(root), crate::create_vm)
}

pub(super) fn vm_create_outcome_inner<F>(
    root: &Path,
    args: &[String],
    flags: &Flags,
    defaults: HostDefaults,
    create: F,
) -> CmdOutcome
where
    F: FnOnce(&crate::VmCreateJob) -> crate::AppResult<VmConfig>,
{
    let parsed = match parse_create_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return CmdOutcome::usage(error),
    };
    let name = match resolve_name(parsed.name.clone(), flags.vm.as_deref(), CREATE_USAGE) {
        Ok(name) => name,
        Err(error) => return CmdOutcome::usage(error),
    };
    let sizing = resolve_sizing(&parsed.sizing_flags(), parsed.disk_size_gib, &defaults);
    if let Err(error) = validate_sizing(&name, &sizing) {
        return CmdOutcome::usage(format!("{error}\n{CREATE_USAGE}"));
    }
    if let Some(failure) = host_limit_failure(parsed.memory_mib, parsed.cpus, &defaults) {
        return failure;
    }
    let vm_dir = root.join("vms").join(&name);
    if let Some(error) = crate::vm::existing_vm_error(root, &name) {
        let message = error.to_string();
        return CmdOutcome::fail_with(
            json!({ "error": message, "created": false, "name": name }),
            message,
        );
    }
    let preflight = match preflight_engine(root) {
        Ok(preflight) => preflight,
        Err(error) => {
            return stage_failure(&name, "preflight", false, false, false, error, json!({}));
        }
    };
    let macos_version = parsed
        .macos_version
        .clone()
        .unwrap_or_else(|| String::from(DEFAULT_MACOS_VERSION));
    if let Err(error) = check_macos_installable(&parsed.installer_plan, &macos_version) {
        return CmdOutcome::usage(format!("{error}\n{CREATE_USAGE}"));
    }
    let warning = disk_space_warning(&sizing, &defaults);
    let gpu_select = parsed
        .gpu
        .clone()
        .unwrap_or_else(|| preflight.settings.gpu_select.clone());
    let job = build_create_job(
        root,
        &name,
        &sizing,
        (
            parsed.forward_ssh,
            parsed.forward_smb,
            parsed.forward_screen_sharing,
        ),
        crate::bridge_port_for(root, &name),
        None,
        &preflight.engine_id,
        parsed.guest_tools,
        parsed.storage_dir.clone(),
    );
    let created_config = match create(&job) {
        Ok(config) => config,
        Err(error) => {
            // `create_vm` writes the skeleton (`vm.toml`, token) before the
            // provisioning steps that can fail; it stays behind for
            // inspection instead of being deleted.
            return stage_failure(
                &name,
                "create",
                vm_dir.join("vm.toml").is_file(),
                false,
                false,
                error.to_string(),
                json!({}),
            );
        }
    };
    let mut warnings: Vec<String> = warning.into_iter().collect();
    if let Err(error) = crate::apply_host_settings_sync(root, &name) {
        warnings.push(format!("host settings were not applied: {error}"));
    }
    let installer_ready = !matches!(parsed.installer_plan, InstallerPlan::Skip);
    if matches!(parsed.installer_plan, InstallerPlan::Skip) {
        if let Err(error) =
            crate::vm::apply_vm_update(root, &name, |config| config.installer_attached = false)
        {
            return stage_failure(&name, "installer", true, false, false, error, json!({}));
        }
    } else {
        match prepare_installer(
            root,
            &name,
            &preflight.engine_id,
            &parsed.installer_plan,
            &macos_version,
            &created_config,
        ) {
            Ok(()) => {
                if let Err(error) = crate::vm::apply_vm_update(root, &name, |config| {
                    config.installer_attached = true;
                }) {
                    return stage_failure(&name, "installer", true, false, false, error, json!({}));
                }
            }
            Err(error) => {
                // Never leave a dangling attach flag on a skeleton whose
                // installer image does not exist.
                let _ = crate::vm::apply_vm_update(root, &name, |config| {
                    config.installer_attached = false
                });
                return stage_failure(&name, "installer", true, false, false, error, json!({}));
            }
        }
    }
    if let Err(error) = register_vm(
        root,
        &name,
        &preflight.engine_id,
        parsed.installer_plan.is_offline(),
        &gpu_select,
    ) {
        return stage_failure(
            &name,
            "register",
            true,
            false,
            installer_ready,
            error,
            json!({}),
        );
    }
    let mut started = false;
    if parsed.start {
        match start_created_vm(
            root,
            &name,
            &preflight.engine_id,
            &parsed.installer_plan,
            &gpu_select,
        ) {
            Ok(()) => started = true,
            Err(error) => {
                return stage_failure(
                    &name,
                    "start",
                    true,
                    true,
                    installer_ready,
                    error,
                    json!({ "started": false }),
                );
            }
        }
    }
    let mut data = json!({
        "created": true,
        "name": name,
        "stage": "done",
        "registered": true,
        "installer_ready": installer_ready,
        "installer_kind": parsed.installer_plan.kind_label(),
        "started": started,
        "engine_id": preflight.engine_id,
        "vm_dir": vm_dir.to_string_lossy().into_owned(),
        "storage_dir": crate::vm_paths::storage_dir(root, &name, &created_config)
            .to_string_lossy()
            .into_owned(),
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut data, sizing_json(&sizing)) {
        base.extend(extra);
    }
    if !warnings.is_empty() {
        data["warnings"] = json!(warnings);
        data["warning"] = json!(warnings.join("; "));
    }
    let human = format!(
        "VM {name} created, registered and {}{}.",
        if installer_ready {
            if matches!(parsed.installer_plan, InstallerPlan::Skip) {
                "no installer attached"
            } else {
                "installer ready"
            }
        } else {
            "no installer attached"
        },
        if started { ", started" } else { "" }
    );
    CmdOutcome::ok(data, human)
}

// ---------------------------------------------------------------------
// vm import outcome
// ---------------------------------------------------------------------

/// The injectable tool/registration seam behind `vm import`
/// ([`vm_import_outcome_inner`]): how bundle tools resolve, and how the
/// imported VM registers with `reims-ctl`. Production ([`Self::production`])
/// resolves the installed bundle's tools and registers through
/// `CtlClient` exactly as before. Tests point the resolver at script
/// shims (`reims_testkit::write_executable` — a `.cmd` on Windows) and
/// drive the resolved `reims-ctl` shim from their register closure,
/// because `CtlClient` resolves `bin/reims-ctl.exe` internally and no
/// batch shim can occupy that `.exe` name for `CreateProcess`.
pub(super) struct ImportTools<'a> {
    /// `(root, engine_id, tool) -> path`: the bundle layout in production.
    pub(super) resolve_tool: &'a ToolResolver<'a>,
    /// `(root, name, engine_id, offline, gpu_select) -> ()`: production
    /// registration ([`register_vm`]) in production.
    pub(super) register: &'a RegisterVm<'a>,
}

impl ImportTools<'_> {
    pub(super) fn production() -> Self {
        Self {
            resolve_tool: &bundle_tool,
            register: &register_vm,
        }
    }
}

pub(crate) fn vm_import_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    vm_import_outcome_inner(
        root,
        args,
        flags,
        host_defaults(root),
        crate::create_vm,
        ImportTools::production(),
    )
}

pub(super) fn vm_import_outcome_inner<F>(
    root: &Path,
    args: &[String],
    flags: &Flags,
    defaults: HostDefaults,
    create: F,
    tools: ImportTools<'_>,
) -> CmdOutcome
where
    F: FnOnce(&crate::VmCreateJob) -> crate::AppResult<VmConfig>,
{
    let parsed = match parse_import_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return CmdOutcome::usage(error),
    };
    let name = match resolve_name(parsed.name.clone(), flags.vm.as_deref(), IMPORT_USAGE) {
        Ok(name) => name,
        Err(error) => return CmdOutcome::usage(error),
    };
    let Some(disk_src) = parsed.disk.clone() else {
        return CmdOutcome::usage(format!("vm import requires --disk <path>\n{IMPORT_USAGE}"));
    };
    if crate::disk::is_raw_device_path(&disk_src) {
        return CmdOutcome::usage(format!(
            "refusing to import a raw device path '{}' (an image file is required)\n{IMPORT_USAGE}",
            disk_src.display()
        ));
    }
    if !disk_src.is_file() {
        let message = format!("import source {} does not exist", disk_src.display());
        return CmdOutcome::fail_with(
            json!({ "error": message, "created": false, "name": name, "stage": "preflight" }),
            message,
        );
    }
    let sizing = resolve_sizing(&parsed.sizing_flags(), None, &defaults);
    if let Err(error) = validate_sizing(&name, &sizing) {
        return CmdOutcome::usage(format!("{error}\n{IMPORT_USAGE}"));
    }
    if let Some(failure) = host_limit_failure(parsed.memory_mib, parsed.cpus, &defaults) {
        return failure;
    }
    let vm_dir = root.join("vms").join(&name);
    if let Some(error) = crate::vm::existing_vm_error(root, &name) {
        let message = error.to_string();
        return CmdOutcome::fail_with(
            json!({ "error": message, "created": false, "name": name }),
            message,
        );
    }
    let preflight = match preflight_engine_with(root, tools.resolve_tool) {
        Ok(preflight) => preflight,
        Err(error) => {
            return stage_failure(&name, "preflight", false, false, false, error, json!({}));
        }
    };
    let gpu_select = parsed
        .gpu
        .clone()
        .unwrap_or_else(|| preflight.settings.gpu_select.clone());
    let job = build_create_job(
        root,
        &name,
        &sizing,
        (
            parsed.forward_ssh,
            parsed.forward_smb,
            parsed.forward_screen_sharing,
        ),
        crate::bridge_port_for(root, &name),
        Some(disk_src.clone()),
        &preflight.engine_id,
        parsed.guest_tools,
        parsed.storage_dir.clone(),
    );
    let created_config = match create(&job) {
        Ok(config) => config,
        Err(error) => {
            return stage_failure(
                &name,
                "create",
                vm_dir.join("vm.toml").is_file(),
                false,
                false,
                error.to_string(),
                json!({}),
            );
        }
    };
    // Best effort, as in creation: the host scan-policy write must not
    // fail an otherwise usable import.
    let _ = crate::apply_host_settings_sync(root, &name);
    let img = (tools.resolve_tool)(root, &preflight.engine_id, Tool::QemuImg);
    let progress = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let storage_dir = crate::vm_paths::storage_dir(root, &name, &created_config);
    let imported = crate::disk::import_disk(
        &img,
        &disk_src,
        &storage_dir,
        &progress,
        &cancel,
        crate::i18n::Locale::ENGLISH,
    );
    let dst = match imported {
        Ok(dst) => dst,
        Err(error) => {
            return stage_failure(
                &name,
                "import",
                true,
                false,
                false,
                error.to_string(),
                json!({}),
            );
        }
    };
    // The stored size follows the imported image's virtual size.
    let mut final_sizing = sizing;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    if let Ok(info) = crate::qimg::info(&img, &dst, &tr) {
        let gib = info.virtual_bytes.div_ceil(GIB_BYTES);
        if (32..=16384).contains(&gib) {
            final_sizing.disk_size_gib = gib;
            if let Err(error) =
                crate::vm::apply_vm_update(root, &name, |config| config.disk_size_gib = gib)
            {
                return stage_failure(&name, "import", true, false, false, error, json!({}));
            }
        }
    }
    if let Err(error) = (tools.register)(root, &name, &preflight.engine_id, false, &gpu_select) {
        return stage_failure(&name, "register", true, false, false, error, json!({}));
    }
    let mut started = false;
    if parsed.start {
        match start_created_vm(
            root,
            &name,
            &preflight.engine_id,
            &InstallerPlan::Skip,
            &gpu_select,
        ) {
            Ok(()) => started = true,
            Err(error) => {
                return stage_failure(
                    &name,
                    "start",
                    true,
                    true,
                    false,
                    error,
                    json!({ "started": false }),
                );
            }
        }
    }
    let mut data = json!({
        "created": true,
        "imported": true,
        "name": name,
        "stage": "done",
        "registered": true,
        "installer_ready": false,
        "installer_kind": "existing_disk",
        "started": started,
        "engine_id": preflight.engine_id,
        "vm_dir": vm_dir.to_string_lossy().into_owned(),
        "storage_dir": storage_dir.to_string_lossy().into_owned(),
        "disk_source": disk_src.to_string_lossy().into_owned(),
        "disk_path": dst.to_string_lossy().into_owned(),
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut data, sizing_json(&final_sizing)) {
        base.extend(extra);
    }
    CmdOutcome::ok(
        data,
        format!(
            "VM {name} imported and registered{}.",
            if started { ", started" } else { "" }
        ),
    )
}
