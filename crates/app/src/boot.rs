//! Application startup: CLI/GUI entry points, settings bootstrap and boot state construction.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::CatalogState;
use crate::DEFAULT_RAM_MIB;
use crate::InstallerKind;
use crate::InstallerState;
use crate::Message;
use crate::SetupStep;
use crate::Stage;
use crate::Studio;
use crate::adopted_vm_started_at;
use crate::catalog;
use crate::cli;
use crate::cli_cmd;
use crate::console;
use crate::constants;
use crate::engine_supports_suspend;
use crate::error::AppError;
use crate::fsutil;
use crate::fsutil::portable_root;
use crate::load_vm_config;
use crate::pipe_server;
use crate::run_doctor;
use crate::start_bridge;
use crate::state::Load;
use crate::state::{
    BridgeUiState, DiskImportUiState, DoctorUiState, EngineInstallState, EngineUpdateState,
    EngineUpdateUiState, FullscreenHotkeyState, GpuUiState, InstallerUiState, LocaleState,
    MetricsState, PreviewState, SnapshotUiState, SuspendUiState, ThemeState, TrayState,
    UpdateUiState, VmFormState, VmRuntimeState,
};
use crate::suspend;
use crate::tray;
use crate::ui;
use crate::ui::theme::Notice;
use crate::ui::toast::Store;
use crate::update;

use crate::update_check;
use iced::Size;
use iced::Subscription;
use iced::Task;
use reims_core::prelude::HostOs;
use reims_core::prelude::LogBuffer;
use reims_core::prelude::Settings as StudioSettings;
use reims_core::prelude::load_toml;
use reims_engine_mgr::DEFAULT_VM;
use shadcn_iced::prelude::ApplicationExt;

/// Starts the launcher with the command line it was given.
///
/// `--check` and `--e2e` run the headless engine checks; `--help` prints the
/// usage; no arguments open the GUI. The Windows binary is a thin wrapper
/// around this entry point.
///
/// # Errors
///
/// Returns the iced error when the event loop cannot start. Headless failures
/// exit the process directly so scripts can rely on the exit code.
///
/// # Panics
///
/// Panics only if iced itself panics while creating the window.
pub fn run() -> iced::Result {
    let mut arguments = std::env::args().skip(1);
    match arguments.next().as_deref() {
        Some("--check") => {
            console::attach_for_cli();
            return headless("--check", cli::Mode::Check);
        }
        Some("--e2e") => {
            console::attach_for_cli();
            return headless("--e2e", cli::Mode::Install);
        }
        Some("--cli") => {
            console::attach_for_cli();
            let rest: Vec<String> = arguments.collect();
            std::process::exit(cli_cmd::run_cli(&rest));
        }
        Some("--help") | Some("-h") => {
            console::attach_for_cli();
            println!("Usage: reims-studio [--cli <command> | --check | --e2e | --help]");
            println!("  --cli    headless commands: version, doctor, diagnostics, runtime, vm,");
            println!("           installer, snapshot, compact, shot, qmp, key, type, click,");
            println!("           mouse, drag, focus, update (--cli help)");
            println!("  --check  verify that a built engine is visible to the launcher");
            println!("  --e2e    also verify the engine archive SHA256");
            return Ok(());
        }
        Some(other) => {
            console::attach_for_cli();
            eprintln!("Unknown option: {other}");
            eprintln!("Usage: reims-studio [--cli <command> | --check | --e2e | --help]");
            std::process::exit(2);
        }
        None => {
            // Single-instance handoff: a second GUI launch just asks the
            // running instance to come forward instead of opening twice.
            if pipe_server::try_focus_existing(&portable_root()) {
                return Ok(());
            }
        }
    }
    launch_gui()
}

pub(crate) fn headless(mode: &str, check: cli::Mode) -> iced::Result {
    match cli::check(&portable_root(), check) {
        Ok(report) => {
            println!("{report}");
            println!("{mode}: OK");
            Ok(())
        }
        Err(error) => {
            eprintln!("{mode}: FAIL: {error}");
            std::process::exit(1);
        }
    }
}

pub(crate) fn launch_gui() -> iced::Result {
    // HEAD experiment (vellohead worktree): the workspace is built without
    // the wgpu feature, so the only renderer is the vello_cpu software
    // compositor. The guard below would reject every other value; an
    // explicitly set ICED_BACKEND is still respected (vello-cpu / vello_cpu).
    if std::env::var_os("ICED_BACKEND").is_none() {
        // SAFETY: this runs once on the main thread before iced creates any
        // window or executor thread, so no concurrent reader can observe
        // the change.
        unsafe { std::env::set_var("ICED_BACKEND", "vello-cpu") };
    }
    iced::application(boot, update, ui::view)
        .title(|_: &Studio| String::from("Reims Studio"))
        .theme(|state: &Studio| state.theme.theme.clone())
        .window(window_settings())
        .subscription(subscription)
        .shadcn_iced()
        .run()
}

pub(crate) fn window_settings() -> iced::window::Settings {
    let mut settings = iced::window::Settings {
        size: Size::new(1120.0, 760.0),
        // Close requests are delivered to the subscription instead of
        // exiting here, so `Message::WindowCloseRequested` can minimize
        // to the tray when the preference is on (and exit for real when
        // it is off). True window hiding is not offered by iced 0.14;
        // minimizing to the taskbar/tray is the shipped behaviour.
        exit_on_close_request: false,
        ..iced::window::Settings::default()
    };
    if let Ok(icon) = app_icon() {
        settings.icon = Some(icon);
    }
    settings
}

/// The brand icon for the window, decoded from the embedded PNG.
///
/// The icon is applied at runtime instead of link-time resources, so the same
/// binary carries it on every platform without touching `rc.exe`. 256 pixels is
/// the ceiling worth embedding: Windows scales it down for the title bar and
/// the taskbar, and a bigger source only costs memory once decoded.
pub(crate) fn app_icon() -> Result<iced::window::Icon, String> {
    const ICON_PNG: &[u8] = include_bytes!("../assets/reims-studio.png");
    iced::window::icon::from_file_data(ICON_PNG, None).map_err(|error| format!("{error:?}"))
}

/// Loads settings, creating a valid default file on first launch.
///
/// A corrupt file is preserved as `settings.toml.bak` instead of being
/// silently overwritten, and the caller is told about it.
pub(crate) fn bootstrap_settings(
    root: &Path,
    tr: &crate::i18n::Translator,
) -> (StudioSettings, Option<Notice>) {
    let path = root.join("settings.toml");
    if path.exists() {
        match load_toml::<StudioSettings>(&path) {
            Ok(settings) => return (settings, None),
            Err(_) => {
                let backup = root.join("settings.toml.bak");
                // Best effort: even when the backup cannot be kept, the file is
                // recreated below, so the warning text stays truthful enough.
                let _ = std::fs::rename(&path, &backup);
                let settings = StudioSettings::for_host(HostOs::current());
                if let Err(error) = fsutil::write_toml(&path, &settings) {
                    return (
                        settings,
                        Some(Notice::error(tr.format_error(
                            "boot-settings-recreated-failed",
                            error.to_string(),
                        ))),
                    );
                }
                return (
                    settings,
                    // The backup notice names its argument `$path`, not
                    // `$error`, so it keeps the explicit form.
                    Some(Notice::warning(tr.format_args(
                        "boot-settings-invalid-backup",
                        Some(&crate::i18n::make_args([(
                            "path",
                            crate::i18n::owned_arg(backup.display().to_string()),
                        )])),
                    ))),
                );
            }
        }
    }
    let settings = StudioSettings::for_host(HostOs::current());
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return (
            settings,
            Some(Notice::error(
                tr.format_error("boot-folder-unavailable", error.to_string()),
            )),
        );
    }
    match fsutil::write_toml(&path, &settings) {
        Ok(()) => (settings, None),
        Err(error) => (
            settings,
            Some(Notice::error(tr.format_error(
                "boot-settings-not-written",
                error.to_string(),
            ))),
        ),
    }
}

pub(crate) fn boot() -> (Studio, Task<Message>) {
    let root = portable_root();
    let boot_locale = crate::i18n::resolve(
        ui::load_ui_prefs(&root).language,
        crate::i18n::detect_system_tag().as_deref(),
    )
    .0;
    let boot_tr = crate::i18n::Translator::new(boot_locale);
    let (settings, notice) = bootstrap_settings(&root, &boot_tr);
    let (mut studio, task) = boot_from(root, settings, notice);
    // System tray, created on this (the future event-loop) thread before
    // the window opens. On Linux a missing watcher or an unverifiable
    // host is logged once here (a stock GNOME session has no
    // StatusNotifierWatcher, so the icon can never appear): the
    // close-to-tray preference still minimizes to the taskbar, but the
    // user is told why there is no tray icon. Other platforms keep the
    // old silent failure. Tests go through `boot_from` directly and
    // never create a real tray.
    let tray_model = tray::tray_menu_model(&studio);
    let tray_status = tray::init_tray_status(&tray_model);
    studio.tray.available = tray_status.available();
    if studio.tray.available {
        studio.tray.menu_signature = tray::tray_menu_signature(&tray_model);
    }
    #[cfg(target_os = "linux")]
    match tray_status {
        tray::TrayInit::NoWatcher => {
            studio.tray.tray_watcher_absent_logged = true;
            studio.push_log(studio.locale.tr("act-boot-tray-watcher-absent-log"));
        }
        tray::TrayInit::Indeterminate { running: false } => {
            studio.tray.tray_watcher_absent_logged = true;
            studio.push_log(studio.locale.tr("act-boot-tray-unverified-log"));
        }
        // Running on the unverified fallback: say so once, but there is
        // no absent tray for a later retry to announce.
        tray::TrayInit::Indeterminate { running: true } => {
            studio.push_log(studio.locale.tr("act-boot-tray-unverified-log"));
        }
        tray::TrayInit::Ready => {}
    }
    // Single-instance pipe: `--cli` invocations and second GUI launches
    // hand off to this instance instead of competing with it. A bind
    // failure just means no handoff channel: `--cli` commands still run
    // direct, focus requests never arrive, and a second launch that
    // slips past the `run` check opens its own window. Degraded but
    // functional everywhere, so it is logged (like the catalog failure
    // in `boot_from`) instead of shown as a status notice.
    let pipe_root = studio.portable_root.clone();
    if !pipe_server::serve(
        pipe_root,
        studio.tray.pipe_focus.clone(),
        studio.tray.pipe_op_inflight.clone(),
        studio.tray.pipe_vm_event.clone(),
    ) {
        studio.push_log(studio.locale.tr("act-boot-pipe-unavailable-log"));
    }
    // Host checks run on every launch, off the UI thread. The window opens
    // immediately; the settings card reports progress and the result.
    let doctor = if studio.stage == Stage::Dashboard {
        run_doctor(&mut studio)
    } else {
        Task::none()
    };
    let snapshots = if studio.stage == Stage::Dashboard {
        crate::actions::list_snapshots_task(&mut studio)
    } else {
        Task::none()
    };
    // An adopted VM (launcher restarted mid-run) gets its guest bridge back
    // immediately instead of waiting for the next manual start.
    let bridge = if studio.vm.launched {
        start_bridge(&mut studio)
    } else {
        Task::none()
    };
    // Refresh the engine catalog in the background: the cache loaded at
    // boot may predate newly published builds (new changelogs included).
    // Silent by design — a failure keeps the cached catalog, no toast.
    let catalog_root = studio.portable_root.clone();
    let catalog_channel = studio.channel;
    let catalog = Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                catalog::fetch(&catalog_root, catalog_channel)
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(format!("catalog task failed: {error}"))),
            }
        },
        Message::CatalogBootRefreshed,
    );
    // Subscribed engine-update channels beyond the current catalog
    // channel refresh silently too, for offer evaluation only.
    let engine_catalogs = crate::engine_catalogs_task(&mut studio);
    (
        studio,
        Task::batch([task, doctor, snapshots, bridge, catalog, engine_catalogs]),
    )
}

/// Builds initial state from explicit inputs so tests never write to the repo.
pub(crate) fn boot_from(
    portable_root: PathBuf,
    settings: StudioSettings,
    settings_notice: Option<Notice>,
) -> (Studio, Task<Message>) {
    let sentinel = portable_root.join("ui_booting.flag");
    if let Some(parent) = sentinel.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        // Diagnostic marker only: the timer clears it, and a failed write just
        // means there is nothing to clear.
        let _ = std::fs::write(&sentinel, b"booting");
    }
    let setup_done = portable_root.join("setup_done.flag").exists();
    let bridge_token = format!("{:032x}", rand::random::<u128>());
    let prefs = ui::load_ui_prefs(&portable_root);
    let locale_state = LocaleState::resolve(prefs.language);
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
    if let Some(notice) = &settings_notice {
        logs.push(notice.text.clone());
    }
    let (engines, catalog_state, status) =
        match catalog::load_channel(&portable_root, settings.channel) {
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
                    Notice::info(locale_state.tr("act-boot-catalog-loaded")),
                )
            }
            Err(error) => {
                logs.push(
                    locale_state.tr_error("act-boot-catalog-unavailable-log", error.to_string()),
                );
                (
                    Vec::new(),
                    CatalogState::Empty,
                    Notice::info(locale_state.tr("act-boot-no-catalog")),
                )
            }
        };
    // Prefer a build whose bundle is already unpacked so the first launch
    // starts with a usable engine when one is present on disk.
    let selected_engine =
        catalog::preferred_engine_index(&engines, &portable_root, settings.channel);
    let installed_engine_id =
        catalog::installed_engine_id(&portable_root, settings.channel, &engines);
    let status = settings_notice.unwrap_or(status);
    let mode = prefs.mode;
    let ui_theme = ui::theme_for(&prefs);
    let vm_config = load_vm_config(&portable_root, DEFAULT_VM);
    // An installer already attached to the VM is ready on boot. Deriving the
    // badge from the stored VM state instead of leaving it Idle keeps the
    // dashboard honest for an existing, prepared machine.
    let installer = if vm_config
        .as_ref()
        .is_some_and(|config| config.installer_attached)
    {
        InstallerState::Ready
    } else {
        InstallerState::Idle
    };
    let suspend_supported = installed_engine_id
        .as_deref()
        .is_some_and(|engine_id| engine_supports_suspend(&portable_root, engine_id));
    // A sealed suspend pair survives launcher restarts. An unreadable record
    // still counts as present so it can be discarded explicitly instead of
    // being silently ignored by a fresh start.
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&portable_root, DEFAULT_VM);
    // A QEMU that outlived the launcher (closed mid-run, crash) is adopted:
    // the pidfile plus the OS process creation time restore the running
    // state and the real uptime instead of claiming the VM is stopped.
    let adopted_started_at = adopted_vm_started_at(&ctl_dir);
    let suspended = if adopted_started_at.is_some() {
        None
    } else {
        suspend::read_suspend_info(&ctl_dir).or_else(|| {
            suspend::has_suspend_state(&ctl_dir).then(|| suspend::SuspendInfo {
                schema_version: 0,
                vm_name: String::from(DEFAULT_VM),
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
            })
        })
    };
    // Binding-editor drafts seed from the saved rules so the Settings
    // card opens showing exactly what `vm.toml` holds.
    let keymap_binding_drafts: Vec<(String, String)> =
        vm_config.as_ref().map_or_else(Vec::new, |config| {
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
        seed_ime_bridge,
        seed_clipboard,
        seed_ram,
        seed_vcpus,
        seed_resolution,
        seed_auto_guest_setup,
        seed_audio,
        seed_graphics,
        seed_disk_bus,
    ) = vm_config.as_ref().map_or(
        (
            true,
            1,
            true,
            false,
            false,
            reims_core::prelude::ClipboardPolicy::from_legacy_files_enabled(true),
            DEFAULT_RAM_MIB.to_string(),
            String::from("4"),
            String::from("1920x1080"),
            true,
            true,
            reims_core::prelude::GraphicsMode::Reims,
            reims_core::prelude::DiskBus::Nvme,
        ),
        |config| {
            (
                config.lock_aspect_ratio,
                config.displays,
                config.auto_resolution,
                config.borderless,
                config.ime_bridge,
                reims_core::contracts::effective_clipboard_policy(config),
                config.ram_mib.to_string(),
                config.vcpus.to_string(),
                format!("{}x{}", config.resolution.width, config.resolution.height),
                config.auto_guest_setup,
                config.audio,
                config.graphics,
                config.disk_bus,
            )
        },
    );
    let mut studio = Studio {
        portable_root,
        sentinel,
        ticks: 0,
        booted_at: std::time::Instant::now(),
        channel: settings.channel,
        bridge_token,
        stage: if setup_done {
            Stage::Dashboard
        } else {
            Stage::Setup(SetupStep::Welcome)
        },
        engines,
        selected_engine,
        catalog_state,
        pending_action: None,
        last_action: None,
        installed_engine_id,
        vm_name: String::from(DEFAULT_VM),
        status,
        toasts: Store::default(),
        logs,
        logs_ui: crate::state::LogUiState::new(
            prefs
                .log_height_px
                .map_or(crate::ui::LOG_HEIGHT_DEFAULT, crate::ui::clamp_log_height),
        ),
        paused: false,
        show_logs: false,
        vm_config,
        form: VmFormState {
            macos_version: String::from("26.4"),
            ram: seed_ram,
            vcpus: seed_vcpus,
            disk_size_gib: String::from("128"),
            resolution: seed_resolution,
            bridge_port: settings.bridge_port.to_string(),
            qmp_port: settings.qmp_port.to_string(),
            forward_ssh: true,
            forward_smb: false,
            forward_screen_sharing: false,
            auto_guest_setup: seed_auto_guest_setup,
            lock_aspect_ratio: seed_lock_aspect,
            displays: seed_displays,
            auto_resolution: seed_auto_resolution,
            borderless: seed_borderless,
            ime_bridge: seed_ime_bridge,
            clipboard: seed_clipboard,
            audio: seed_audio,
            graphics: seed_graphics,
            disk_bus: seed_disk_bus,
            keymap: reims_core::prelude::KeymapConfig::default(),
            keymap_custom_forced: false,
            keymap_binding_drafts,
            post_install_applied: false,
            vm_created: false,
            modal: None,
        },
        vm: VmRuntimeState {
            launched: adopted_started_at.is_some(),
            launch_error: None,
            status: None,
            started_at: adopted_started_at,
            liveness_misses: 0,
            window_pid: None,
            guest_window: None,
            borderless_applied: false,
            fullscreen_applied: false,
            fullscreen_on: false,
            aspect_size: None,
            aspect_stable: 0,
            window_generation: 0,
            window_discovery_pending: false,
            window_next_probe_tick: 0,
            #[cfg(test)]
            liveness_override: None,
            vm_confirm: None,
            delete_keep_files: false,
            deleting: false,
        },
        snapshots: SnapshotUiState {
            list: Load::Idle,
            name: String::new(),
            confirm: None,
            start_confirm_installer: false,
            busy: false,
            compacting: false,
            compact_progress: Arc::new(AtomicU64::new(0)),
            resize_open: false,
            resize_draft: String::new(),
            resizing: false,
            pending_resize: None,
        },
        suspend: SuspendUiState {
            info: suspended,
            busy: false,
            progress: Arc::new(AtomicU64::new(0)),
            supported: suspend_supported,
        },
        preview: PreviewState {
            frame: None,
            busy: false,
            error: None,
            last_capture: None,
        },
        installer: InstallerUiState {
            state: installer,
            kind: InstallerKind::Online,
            source: String::new(),
            done: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            progress: 0,
            progress_total: 0,
        },
        disk_import: DiskImportUiState {
            state: crate::state::DiskImportState::Idle,
            progress: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
        },
        engine_install: EngineInstallState {
            installing: false,
            failed: false,
            cancel: Arc::new(AtomicBool::new(false)),
            counter: Arc::new(AtomicU64::new(0)),
            downloaded: 0,
            total: 0,
        },
        bridge: BridgeUiState {
            stop: None,
            healthy: false,
            health_pending: false,
            clipboard_local: String::new(),
            clipboard_remote: String::new(),
            clipboard_capture_pending: false,
            clipboard_guest_pending: false,
            clipboard_guest_since: 0,
            clipboard_probe_sequence: 0,
            clipboard_policy_handle: None,
            clipboard_stats: None,
            clipboard_stats_pending: false,
            clipboard_sequence: 0,
            clipboard_posted_fingerprint: String::new(),
            clipboard_applied_id: 0,
            clipboard_pending_text: None,
            agent_active: false,
            ime_hook: None,
            ime_probe: None,
            ime_healthy_flag: Arc::new(AtomicBool::new(false)),
            ime_dispatcher_stop: None,
            ime_dispatcher_join: None,
            ime_log_rx: None,
            network_report: None,
            network_pending: false,
            active_window_pending: false,
            guest_activity: None,
            paste_fetch_pending: false,
            paste_sending: false,
            paste_handled_seq: 0,
            paste_claim: None,
            frontmost_paste: None,
            frontmost_write_pending: false,
            auto_setup_tried: false,
            forward_draft_host: String::from("8080"),
            forward_draft_guest: String::from("80"),
            forward_draft_udp: false,
            forward_draft_all: false,
            restart_pending: false,
            restart_confirm: false,
        },
        gpu: GpuUiState {
            select: settings.gpu_select.clone(),
            gpus: Vec::new(),
            auto_choice: None,
            probe_ok: false,
        },
        doctor: DoctorUiState {
            report: None,
            warning_signature: None,
            ran_at: None,
            busy: false,
            fixes: Vec::new(),
            fix_busy: false,
            fix_all_pending: false,
            whpx_pending_reboot: false,
        },
        metrics: MetricsState {
            host_available_mib: None,
            cpu_logical: 0,
            cpu_physical: 0,
            screen_native: None,
            host: None,
            busy: false,
            vm: None,
            vm_busy: false,
        },
        theme: ThemeState {
            mode,
            theme: ui_theme,
            base: prefs.base,
            accent: prefs.accent,
            radius: prefs.radius,
            follow_system: prefs.follow_system,
            viewport_w: 1120.0,
            open_dropdown: None,
        },
        locale: locale_state,
        update: UpdateUiState {
            state: update_check::UpdateState::Idle,
            card_open: false,
            dismissed_version: None,
            last_check: None,
            check_pending: false,
            autoupdate: prefs.autoupdate,
            downloaded: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            speed: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
        },
        engine_update: EngineUpdateUiState {
            state: EngineUpdateState::Idle,
            banner_open: true,
            dismissed_engine_id: None,
            skipped_incompatible_id: None,
            last_check: None,
            check_pending: false,
            subscribed: prefs.engine_update_channels.clone(),
            catalogs: Vec::new(),
            pending_apply: None,
        },
        tray: TrayState {
            minimize: prefs.tray_minimize,
            menu_signature: String::new(),
            available: false,
            init_retry_ticks: 0,
            tray_watcher_absent_logged: false,
            pipe_focus: Arc::new(AtomicBool::new(false)),
            pipe_op_inflight: Arc::new(AtomicBool::new(false)),
            pipe_vm_event: Arc::new(std::sync::atomic::AtomicU8::new(0)),
        },
        fullscreen_hotkey: FullscreenHotkeyState {
            enabled: prefs.fullscreen_hotkey_enabled,
            chord_draft: prefs.fullscreen_hotkey.clone(),
            saved_chord: prefs.fullscreen_hotkey.clone(),
            invalid: false,
            service: None,
            failure_reported_for: None,
            service_failed_reported: false,
        },
    };
    // A newer subscribed build already in the boot cache is offered on
    // the first frame; the background refresh re-evaluates when it lands.
    crate::evaluate_engine_update(&mut studio);
    (studio, Task::none())
}

/// Whether the toast store currently wants ~60 fps redraws.
///
/// Kept separate from [`subscription`] so the rule is testable without an iced
/// runtime: animation frames are only useful while a spinner is on screen.
pub(crate) fn animation_frames_needed(store: &Store) -> bool {
    store.needs_animation()
}

/// Whether periodic work needs the fast (250 ms) tick right now.
///
/// Every tick rebuilds the whole view and, on the software renderer,
/// re-rasters the entire window — at 4 fps idle that measurably janks
/// scrolling and burns CPU for nothing. The fast tick is therefore
/// owed only where sub-second cadence is actually consumed:
///
/// * the Dashboard with a launched VM (live preview and meters, the
///   paste poll, host-clipboard probes);
/// * a modal or toast on screen (expiry and progress chrome);
/// * a bridge operation in flight whose deadlines are sub-second
///   (a frontmost send — soft/hard deadlines of 1.2 s/3 s — or a
///   staged paste claim the host must press for). The guest-to-host
///   longpoll is *not* listed: it is steady-state while the bridge is
///   healthy and its completion handler restarts it immediately, so
///   the tick only ever launches it, which one second does fine;
/// * any progress operation already in flight (installs, downloads,
///   suspend/compact), as before.
///
/// Everything else keeps its wall-clock cadence at the relaxed
/// one-second tick: the tick handler's `periodic` divisor shrinks so
/// host/VM meters, bridge health, liveness and adoption still run
/// every two seconds, guest-window preferences apply within a second,
/// and the network/active-window reports simply poll less often
/// while their page is not even visible.
pub(crate) fn needs_fast_tick(studio: &Studio) -> bool {
    (studio.vm.launched && studio.stage == Stage::Dashboard)
        || studio.form.modal.is_some()
        || studio.snapshots.resize_open
        || studio.snapshots.confirm.is_some()
        || studio.snapshots.start_confirm_installer
        || studio.vm.vm_confirm.is_some()
        || !studio.toasts.is_empty()
        || studio.bridge.clipboard_capture_pending
        || studio.bridge.paste_sending
        || studio.bridge.paste_claim.is_some()
        || studio.bridge.frontmost_paste.is_some()
        || studio.bridge.frontmost_write_pending
        || studio.engine_install.installing
        || matches!(studio.installer.state, InstallerState::Downloading(_))
        || matches!(
            studio.disk_import.state,
            crate::state::DiskImportState::Running
        )
        || studio.suspend.busy
        || studio.snapshots.compacting
        || studio.update.state.is_downloading()
        || studio.pending_action.is_some()
}

/// The tick period for the current state: [`constants::TICK`] while
/// [`needs_fast_tick`], one second otherwise.
pub(crate) fn tick_interval(studio: &Studio) -> std::time::Duration {
    if needs_fast_tick(studio) {
        constants::TICK
    } else {
        std::time::Duration::from_secs(1)
    }
}

pub(crate) fn subscription(studio: &Studio) -> Subscription<Message> {
    // The tick drives toast expiry and live progress. Its cadence adapts:
    // fast while anything is live, relaxed while idle (see needs_fast_tick).
    let interval = tick_interval(studio);
    let tick = iced::time::every(interval).map(|_| Message::Tick);
    // Files dropped on the window land in the guest's shared folder; resizes
    // feed the responsive wide/narrow layout choice.
    let window_events = iced::window::events().filter_map(|(_id, event)| match event {
        iced::window::Event::FileDropped(path) => Some(Message::FileDropped(path)),
        iced::window::Event::Resized(size) => Some(Message::WindowResized(size)),
        _ => None,
    });
    // The window closes only through this message (see `window_settings`):
    // the handler minimizes to the tray or exits for real.
    let closes = iced::window::close_requests().map(Message::WindowCloseRequested);
    let mut subscriptions = vec![tick, window_events, closes];
    // ~60 fps: the toast's canvas spinner follows these full redraws, so the
    // stream only exists while a toast actually animates — or while the
    // update card's progress ring is downloading.
    if animation_frames_needed(&studio.toasts) || studio.update.state.is_downloading() {
        subscriptions
            .push(iced::time::every(constants::ANIMATION_TICK).map(|_| Message::AnimationTick));
    }
    Subscription::batch(subscriptions)
}
