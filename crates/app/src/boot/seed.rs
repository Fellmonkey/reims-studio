//! Boot preparation helpers: log buffer, engine catalog, data-path repair,
//! VM adoption and the initial form state.

use std::path::Path;

use crate::CatalogState;
use crate::DEFAULT_RAM_MIB;
use crate::adopted_vm_started_at_with;
use crate::catalog;
use crate::state::AutoinstallUiState;
use crate::state::LocaleState;
use crate::state::VmFormState;
use crate::suspend;
use crate::ui::theme::{Notice, Tone};
use reims_core::prelude::Channel;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::LogBuffer;
use reims_core::prelude::Settings as StudioSettings;
use reims_core::prelude::VmConfig;

/// The catalog half of the boot state: the loaded engine list plus the
/// selection and status derived from it.
pub(super) struct CatalogSeed {
    pub(super) engines: Vec<EngineRelease>,
    pub(super) selected_engine: Option<usize>,
    pub(super) catalog_state: CatalogState,
    pub(super) status: Notice,
    pub(super) installed_engine_id: Option<String>,
}

/// Fills the boot log buffer: startup lines, the language line and the
/// settings notice, in the order the constructor originally pushed them.
pub(super) fn logs(
    locale_state: &LocaleState,
    settings: &StudioSettings,
    settings_notice: Option<&Notice>,
) -> LogBuffer {
    let mut logs = LogBuffer::new(256);
    logs.push(locale_state.tr_args(
        "act-boot-started-log",
        &crate::i18n::make_args([(
            "backend",
            crate::i18n::owned_arg(
                std::env::var("ICED_BACKEND").unwrap_or_else(|_| String::from("default")),
            ),
        )]),
    ));
    logs.push(locale_state.tr_args(
        "act-boot-channel-log",
        &crate::i18n::make_args([(
            "channel",
            crate::i18n::owned_arg(settings.channel.to_string()),
        )]),
    ));
    logs.push(locale_state.tr_args(
        "act-boot-language-log",
        &crate::i18n::make_args([
            ("tag", crate::i18n::str_arg(locale_state.active.tag())),
            (
                "system",
                crate::i18n::str_arg(locale_state.system_tag.as_deref().unwrap_or("unknown")),
            ),
        ]),
    ));
    if settings_notice.is_none() {
        logs.push(locale_state.tr("act-boot-settings-present-log"));
    }
    if let Some(notice) = settings_notice {
        // Logs are records, not live chrome: resolve now in the locale the
        // boot is running in.
        logs.push(notice.resolve(&locale_state.translator));
    }
    logs
}

/// Loads the cached engine catalog for `channel` and derives the selected
/// and installed engine ids; the settings notice wins over the catalog one.
pub(super) fn catalog(
    portable_root: &Path,
    channel: Channel,
    boot_vm: &str,
    locale_state: &LocaleState,
    logs: &mut LogBuffer,
    settings_notice: Option<Notice>,
) -> CatalogSeed {
    let (engines, catalog_state, status) = match catalog::load_channel(portable_root, channel) {
        Ok(list) => {
            logs.push(locale_state.tr_count(
                "act-boot-catalog-count-log",
                u64::try_from(list.len()).unwrap_or(u64::MAX),
            ));
            let state = if list.is_empty() {
                CatalogState::Empty
            } else {
                CatalogState::Cached
            };
            (
                list,
                state,
                Notice::key(Tone::Info, "act-boot-catalog-loaded"),
            )
        }
        Err(error) => {
            logs.push(locale_state.tr_error("act-boot-catalog-unavailable-log", error.to_string()));
            (
                Vec::new(),
                CatalogState::Empty,
                Notice::key(Tone::Info, "act-boot-no-catalog"),
            )
        }
    };
    // Prefer a build whose bundle is already unpacked so the first launch
    // starts with a usable engine when one is present on disk.
    let selected_engine = catalog::preferred_engine_index(&engines, portable_root, channel);
    let installed_engine_id =
        catalog::installed_engine_id(portable_root, boot_vm, channel, &engines);
    let status = settings_notice.unwrap_or(status);
    CatalogSeed {
        engines,
        selected_engine,
        catalog_state,
        status,
        installed_engine_id,
    }
}

/// Boot auto-repair of stored absolute paths, before adoption reads any
/// registration: a portable folder moved by hand (or copied without the
/// migration) still names its old prefix in the generated `reims-ctl`
/// registrations and suspend records. The repair is idempotent and
/// rewrites only paths whose file exists under this root; a failure is
/// logged and never blocks the start. The incomplete-migration marker
/// means this folder was itself a migration destination that never
/// committed — worth a log line (Doctor carries the finding); the folder
/// stays in use as the data folder either way.
pub(super) fn data_repair(root: &Path, locale_state: &LocaleState, logs: &mut LogBuffer) {
    match crate::datamigrate::repair_paths_at(root) {
        Ok(report) => {
            let repaired = report.repaired_ctl.len() + report.repaired_suspend.len();
            if repaired > 0 {
                logs.push(locale_state.tr_args(
                    "act-boot-data-repaired-log",
                    &crate::i18n::make_args([(
                        "count",
                        crate::i18n::num_arg(u64::try_from(repaired).unwrap_or(u64::MAX)),
                    )]),
                ));
            }
            for warning in &report.warnings {
                logs.push(warning.clone());
            }
        }
        Err(error) => {
            logs.push(locale_state.tr_error("act-boot-data-repair-failed-log", error));
        }
    }
    if root.join(crate::datamigrate::MARKER_FILE).is_file() {
        logs.push(locale_state.tr("act-boot-migration-incomplete-log"));
    }
}

/// Adopts a QEMU that outlived the launcher (closed mid-run, crash): the
/// runtime record (pid, start time, engine) or the legacy pidfile plus the
/// OS process creation time restore the running state and the real uptime
/// instead of claiming the VM is stopped. A sealed suspend pair survives
/// launcher restarts; an unreadable record still counts as present so it
/// can be discarded explicitly instead of being silently ignored by a
/// fresh start. The third value is the adoption refusal note (an
/// unreadable or newer runtime record), for the boot log.
pub(super) fn adoption(
    root: &Path,
    boot_vm: &str,
    installed_engine_id: Option<&str>,
    qemu_alive: &dyn Fn(u32) -> bool,
) -> (
    Option<std::time::Instant>,
    Option<suspend::SuspendInfo>,
    Option<String>,
) {
    let engine = crate::vm::adoption_engine_id(root, boot_vm, installed_engine_id);
    let outcome = adopted_vm_started_at_with(root, boot_vm, engine.as_deref(), qemu_alive);
    let adopted_started_at = outcome.started_at;
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, boot_vm);
    let suspended = if adopted_started_at.is_some() {
        None
    } else {
        suspend::read_suspend_info(&ctl_dir).or_else(|| {
            suspend::has_suspend_state(&ctl_dir).then(|| suspend::SuspendInfo {
                schema_version: 0,
                vm_name: boot_vm.to_owned(),
                ram_mib: 0,
                vcpus: 0,
                resolution: String::new(),
                graphics: String::new(),
                disk_bus: String::new(),
                config_hash: String::new(),
                engine_id: String::new(),
                qemu_revision: String::new(),
                media: Vec::new(),
                created_at_unix: 0,
                vmstate_size: 0,
                display_profile: None,
            })
        })
    };
    (adopted_started_at, suspended, outcome.notice)
}

/// The dashboard DNS editor's endpoint draft: the saved config's endpoint,
/// or the Cloudflare default when there is none.
pub(super) fn dns_endpoint(vm_config: Option<&VmConfig>) -> String {
    vm_config.map_or_else(
        || String::from(reims_core::contracts::DEFAULT_DOH_ENDPOINT),
        |config| reims_core::contracts::effective_dns_config(config).endpoint,
    )
}

/// Seeds the form and the autoinstall panel from the saved VM config so
/// Settings opens showing exactly what `vm.toml` holds; fresh installs get
/// the helpful defaults.
pub(super) fn form_state(
    portable_root: &Path,
    boot_vm: &str,
    settings: &StudioSettings,
    vm_config: Option<&VmConfig>,
) -> (VmFormState, AutoinstallUiState) {
    // Binding-editor drafts seed from the saved rules so the Settings
    // card opens showing exactly what `vm.toml` holds.
    let keymap_binding_drafts: Vec<(String, String)> = vm_config.map_or_else(Vec::new, |config| {
        config
            .keymap
            .bindings
            .iter()
            .map(|binding| (binding.host.clone(), binding.guest.clone()))
            .collect()
    });
    // Display/clipboard toggles seed from the saved config so Settings
    // opens showing exactly what vm.toml holds.
    // Fresh installs (no saved VM yet) start with the helpful trio on —
    // aspect lock, auto-resolution and file/image clipboard sync — and
    // borderless off; an existing VM seeds exactly what vm.toml holds.
    let (
        seed_lock_aspect,
        seed_displays,
        seed_auto_resolution,
        seed_borderless,
        seed_drop_to_guest,
        seed_ime_bridge,
        seed_clipboard,
        seed_ram,
        seed_vcpus,
        seed_resolution,
        seed_audio,
        seed_graphics,
        seed_disk_bus,
        seed_disk_extended_l2,
        seed_disk_cache,
        seed_verbose,
        seed_mac,
        seed_target_display,
    ) = vm_config.map_or(
        (
            true,
            1,
            true,
            false,
            false,
            false,
            reims_core::prelude::ClipboardPolicy::from_legacy_files_enabled(true),
            DEFAULT_RAM_MIB.to_string(),
            String::from("4"),
            String::from("1920x1080"),
            true,
            reims_core::prelude::GraphicsMode::Reims,
            reims_core::prelude::DiskBus::Nvme,
            false,
            reims_core::prelude::DiskCache::Default,
            false,
            String::from("52:54:00:11:22:33"),
            String::new(),
        ),
        |config| {
            (
                config.lock_aspect_ratio,
                config.displays,
                config.auto_resolution,
                config.borderless,
                config.drop_to_guest,
                crate::bridge::ime_bridge_effective(
                    config.ime_bridge,
                    reims_platform::IME_BRIDGE_SUPPORTED,
                ),
                reims_core::contracts::effective_clipboard_policy(config),
                config.ram_mib.to_string(),
                config.vcpus.to_string(),
                format!("{}x{}", config.resolution.width, config.resolution.height),
                config.audio,
                config.graphics,
                config.disk_bus,
                config.disk_extended_l2,
                config.disk_cache,
                config.verbose,
                config.mac.clone(),
                config.target_display.clone().unwrap_or_default(),
            )
        },
    );
    // The unattended-install form seeds from the saved intent, and the
    // dashboard panel from the last checkpoint a previous session left
    // (a stale `running` record is shown as-is; respawning reorients it).
    let seed_autoinstall = vm_config.and_then(|config| config.autoinstall.clone());
    // The network-mode form seeds from the saved intent (NAT when no
    // VM exists yet), so the dashboard card opens on the saved mode.
    let seed_network = vm_config.map_or_else(
        reims_core::contracts::NetworkConfig::nat,
        reims_core::contracts::effective_network_config,
    );
    let mut autoinstall_state = AutoinstallUiState::new(boot_vm.to_owned());
    if let Some(checkpoint) = crate::autoinstall::runner::Checkpoint::load(
        &crate::autoinstall::checkpoint_path(&portable_root.join("vms").join(boot_vm)),
    ) {
        autoinstall_state.apply_view(
            boot_vm.to_owned(),
            crate::autoinstall::StatusView::from_checkpoint(&checkpoint),
        );
    }
    // Clipboard limit drafts are the seeded policy's byte caps shown in
    // whole MiB (the card's input unit; the contract range is bytes).
    let mib = |bytes: u64| (bytes / (1024 * 1024)).to_string();
    let seed_limit_text_mib = mib(seed_clipboard.limits.max_text_bytes);
    let seed_limit_image_mib = mib(seed_clipboard.limits.max_image_bytes);
    let seed_limit_files_mib = mib(seed_clipboard.limits.max_files_bytes);
    // Raw passthrough seeds from the saved config too: the Settings
    // card edits exactly what vm.toml holds, and the wizard's
    // ExistingDisk branch opens on the VM's current backing.
    let (seed_raw_passthrough, seed_raw_path) = vm_config.map_or_else(
        || (false, String::new()),
        |config| {
            (
                config.disk_kind == reims_core::prelude::DiskKind::Raw,
                config.raw_disk_path.clone().unwrap_or_default(),
            )
        },
    );
    let seed_storage_dir = vm_config
        .and_then(|config| config.storage_dir.clone())
        .unwrap_or_default();
    let form = VmFormState {
        macos_version: String::from("tahoe"),
        ram: seed_ram,
        vcpus: seed_vcpus,
        disk_size_gib: String::from("128"),
        storage_dir_draft: seed_storage_dir,
        resolution: seed_resolution,
        bridge_port: settings.bridge_port.to_string(),
        qmp_port: settings.qmp_port.to_string(),
        forward_ssh: true,
        forward_smb: false,
        forward_screen_sharing: false,
        // Seeded from the saved network intent below (the blank
        // NAT default when no VM exists yet).
        network_mode: seed_network.mode,
        network_uplink_guid: seed_network.uplink_guid,
        network_uplink_name: seed_network.uplink_name,
        autoinstall_enabled: seed_autoinstall.is_some(),
        autoinstall_guest_lang: seed_autoinstall.as_ref().map_or_else(
            || reims_core::contracts::DEFAULT_GUEST_LANG.to_owned(),
            |config| config.guest_lang.clone(),
        ),
        autoinstall_sla_accepted: seed_autoinstall
            .as_ref()
            .is_some_and(|config| config.sla_accepted),
        provision_enabled: false,
        provision_full_name: String::new(),
        provision_account_name: String::new(),
        provision_password: String::new(),
        provision_appearance: reims_core::contracts::ProvisionAppearance::Auto,
        provision_sla_accepted: false,
        lock_aspect_ratio: seed_lock_aspect,
        displays: seed_displays,
        auto_resolution: seed_auto_resolution,
        borderless: seed_borderless,
        drop_to_guest: seed_drop_to_guest,
        ime_bridge: seed_ime_bridge,
        guest_tools: vm_config.is_none_or(|config| config.guest_tools),
        clipboard: seed_clipboard,
        clipboard_limit_text_mib: seed_limit_text_mib,
        clipboard_limit_image_mib: seed_limit_image_mib,
        clipboard_limit_files_mib: seed_limit_files_mib,
        verbose: seed_verbose,
        mac: seed_mac,
        usb_draft: String::new(),
        target_display: seed_target_display,
        shared_folder_id_draft: String::new(),
        shared_folder_path_draft: String::new(),
        shared_folder_writable_draft: true,
        audio: seed_audio,
        graphics: seed_graphics,
        disk_bus: seed_disk_bus,
        disk_extended_l2: seed_disk_extended_l2,
        disk_cache: seed_disk_cache,
        raw_disk_passthrough: seed_raw_passthrough,
        raw_disk_path_draft: seed_raw_path,
        raw_disk_candidates: Vec::new(),
        raw_disks_probing: false,
        keymap: reims_core::prelude::KeymapConfig::default(),
        keymap_custom_forced: false,
        keymap_binding_drafts,
        post_install_applied: false,
        vm_created: false,
        modal: None,
    };
    (form, autoinstall_state)
}
