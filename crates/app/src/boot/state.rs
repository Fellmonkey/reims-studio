//! Boot state construction: flags to [`Studio`] and the seed wiring.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::InstallerKind;
use crate::InstallerState;
use crate::Message;
use crate::SetupStep;
use crate::Stage;
use crate::Studio;
use crate::catalog;
use crate::engine_supports_suspend;
use crate::error::AppError;
use crate::fsutil::portable_root;
use crate::load_vm_config;
use crate::pipe_server;
use crate::run_doctor;
use crate::state::Load;
use crate::state::{
    BridgeSession, BridgeUiState, DataMigrateUiState, DiskImportUiState, DoctorUiState,
    EngineInstallState, EngineUpdateState, EngineUpdateUiState, FullscreenHotkeyState, GpuUiState,
    HostIntegrationUiState, InstallerUiState, LocaleState, MetricsState, PipeUiState, PreviewState,
    SnapshotUiState, SuspendUiState, ThemeState, TrayState, UpdateUiState, VmManagerUiState,
    VmRuntimeState,
};
use crate::tray;
use crate::ui;
use crate::ui::theme::Notice;
use crate::ui::toast::Store;
use crate::update_check;
use crate::vm_inventory;
use iced::Task;
use reims_core::prelude::Settings as StudioSettings;
use reims_engine_mgr::DEFAULT_VM;

use super::autostart_vm_message;
use super::has_existing_vm;
use super::seed;

pub(crate) fn boot_with_flags(flags: super::GuiFlags) -> (Studio, Task<Message>) {
    let root = portable_root();
    let boot_locale = crate::i18n::resolve(
        ui::load_ui_prefs(&root).language,
        crate::i18n::detect_system_tag().as_deref(),
    )
    .0;
    let boot_tr = crate::i18n::Translator::new(boot_locale);
    let (settings, notice) = super::bootstrap_settings(&root, &boot_tr);
    let (mut studio, task) = boot_from(root, settings, notice);
    // System tray, created on this (the future event-loop) thread before
    // the window opens. The init outcome is logged once here on every
    // OS: a missing watcher (Linux: a stock GNOME session has no
    // StatusNotifierWatcher, so the icon can never appear) or an
    // unverifiable/failed host (everywhere) would otherwise fail
    // silently while the close-to-tray preference minimizes to the
    // taskbar — the user is told why there is no tray icon. The
    // `NoWatcher` arm's wording is Linux-specific by construction
    // (only the Linux backend produces it); the indeterminate arms
    // are the generic every-OS failure lines. Tests go through
    // `boot_from` directly and never create a real tray.
    let tray_model = tray::tray_menu_model(&studio);
    let tray_vm_status = tray::vm_tray_status(&studio);
    let tray_attention = studio.launch_app.has_attention();
    let tray_tooltip = tray::tray_tooltip(&studio, tray_vm_status);
    let tray_status =
        tray::init_tray_status(&tray_model, tray_vm_status, &tray_tooltip, tray_attention);
    studio.tray.available = tray_status.available();
    if studio.tray.available {
        studio.tray.menu_signature =
            tray::tray_render_signature(&tray_model, tray_vm_status, tray_attention);
    }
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
    // Bounded on purpose: with at most one request per handler thread the
    // queue can never outgrow the handlers, and a request arriving while
    // it is full is answered busy instead of growing memory without limit.
    let (pipe_requests, pipe_inbox) = tokio::sync::mpsc::channel(pipe_server::MAX_QUEUED_REQUESTS);
    if !pipe_server::serve(pipe_root, pipe_requests) {
        studio.push_log(studio.locale.tr("act-boot-pipe-unavailable-log"));
    }
    // The request queue drains into the same reducer as GUI actions; the
    // stream lives for the whole session (it ends only at shutdown).
    let pipe_task = crate::pipe_bridge::pipe_task(pipe_inbox);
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
    // Seed per-VM tools payloads from an older flat `guest-tools/` before any
    // bridge binds, so the first VM keeps its installed agent and port.
    if let Err(error) = crate::bridge::migrate::migrate_flat_guest_tools(&studio.portable_root) {
        studio.push_log(
            studio
                .locale
                .tr_error("act-bridge-agent-prepare-failed-log", error),
        );
    }
    // Every running VM (including an adopted one) gets its own guest bridge
    // immediately instead of waiting for the next manual start.
    let bridge = Task::batch(crate::bridge::sessions::sync_with_running_vms(&mut studio));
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
    // `--background` start: hide on the first task instead of opening
    // visible and covering it up afterwards. Without a tray (or hide
    // support) the window simply stays visible and the log says why —
    // the creation-time `visible: false` setting is deliberately not
    // used, so a failed hide can never strand an invisible launcher.
    let start_hidden_task = if flags.start_hidden {
        if studio.tray.available && reims_platform::main_window_hide_supported() {
            tray::hide_main_window_task_latest()
        } else {
            studio.push_log(studio.locale.tr("act-tray-start-hidden-unavailable-log"));
            Task::none()
        }
    } else {
        Task::none()
    };
    // Prime the Win32 class background brush as soon as the main window
    // exists, before the first frame: the prepaint erase then paints the
    // theme color instead of white. Off Windows it is a no-op; nothing is
    // reordered, the task joins the same boot batch.
    let window_prime = tray::prime_main_window_background_task(&studio.theme.theme);
    // Autostart VM: the persisted preference, or the one-shot
    // `--start-vm` flag. One attempt through the existing handlers; see
    // `autostart_vm_message` for the gates.
    let autostart_vm_task =
        match autostart_vm_message(&studio, flags.start_vm_once || studio.tray.autostart_vm) {
            Some(message) => Task::done(message),
            None => Task::none(),
        };
    // Launch-at-login self-heal: with the preference on, rewrite the
    // entry for the current executable once per launch (idempotent)
    // so moving the portable folder cannot strand a stale shortcut.
    let autostart_heal_task = if studio.tray.autostart_app {
        match crate::fsutil::launch_target() {
            Ok(exe) => {
                let root = studio.portable_root.clone();
                tray::autostart_apply_task(true, exe, root.clone(), root)
            }
            Err(error) => {
                studio.push_log(
                    studio
                        .locale
                        .tr_error("act-tray-autostart-failed", error.to_string()),
                );
                Task::none()
            }
        }
    } else {
        Task::none()
    };
    // Cold `--launch-app`: land the (hidden, or visible when no tray exists)
    // window on the Apps page and start the launch flow after boot state is
    // ready. `--tray`/`--background` keep the normal page.
    let launch_app_intent = flags.launch_app.clone();
    let install_app_intent = flags.install_app.clone();
    if (launch_app_intent.is_some() || install_app_intent.is_some())
        && studio.stage == Stage::Dashboard
    {
        studio.stage = Stage::Apps;
        studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm.name);
    }
    let launch_app_task = match (launch_app_intent, install_app_intent) {
        (Some(intent), _) => Task::done(Message::LaunchApp(intent)),
        (None, Some(intent)) => Task::done(Message::InstallApp(intent)),
        (None, None) => Task::none(),
    };
    (
        studio,
        Task::batch([
            task,
            doctor,
            snapshots,
            bridge,
            catalog,
            engine_catalogs,
            start_hidden_task,
            window_prime,
            autostart_vm_task,
            autostart_heal_task,
            pipe_task,
            launch_app_task,
        ]),
    )
}

/// Builds initial state from explicit inputs so tests never write to the repo.
pub(crate) fn boot_from(
    portable_root: PathBuf,
    settings: StudioSettings,
    settings_notice: Option<Notice>,
) -> (Studio, Task<Message>) {
    let qemu_alive: &dyn Fn(u32) -> bool = &reims_platform::qemu_process_is_alive;
    boot_from_with_probe(portable_root, settings, settings_notice, qemu_alive)
}

/// [`boot_from`] with the QEMU liveness probe injected, so the running-VM
/// binding is testable without a real QEMU process (the platform probe also
/// matches the process name, which no test process can be).
pub(super) fn boot_from_with_probe(
    portable_root: PathBuf,
    settings: StudioSettings,
    settings_notice: Option<Notice>,
    qemu_alive: &dyn Fn(u32) -> bool,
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
    let has_existing_vms = has_existing_vm(&portable_root);
    let bridge_token = crate::vm::new_bridge_token();
    let prefs = ui::load_ui_prefs(&portable_root);
    // Bind the dashboard to a VM that is actually running: the guest-bridge
    // adoption in the tick reads the active VM's pidfile, so a stopped
    // default while another VM runs would strand that VM's bridge. The
    // remembered VM keeps explicit choices stable across restarts.
    let boot_vm = vm_inventory::pick_boot_vm(
        &vm_inventory::boot_vm_candidates_with(&portable_root, qemu_alive),
        prefs.active_vm.as_deref(),
        DEFAULT_VM,
    );
    // Remember the binding for the next boot: the previous pick wins among
    // several running VMs, and the same VM is kept when none runs. A failed
    // write costs only that preference, never the boot.
    if prefs.active_vm.as_deref() != Some(boot_vm.as_str()) {
        let mut remembered_prefs = prefs.clone();
        remembered_prefs.active_vm = Some(boot_vm.clone());
        let _ = ui::save_ui_prefs(&portable_root, &remembered_prefs);
    }
    let locale_state = LocaleState::resolve(prefs.language);
    let mut logs = seed::logs(&locale_state, &settings, settings_notice.as_ref());
    let seed::CatalogSeed {
        engines,
        selected_engine,
        catalog_state,
        status,
        installed_engine_id,
    } = seed::catalog(
        &portable_root,
        settings.channel,
        &boot_vm,
        &locale_state,
        &mut logs,
        settings_notice,
    );
    let mode = prefs.mode;
    let ui_theme = ui::theme_for(&prefs);
    let vm_config = load_vm_config(&portable_root, &boot_vm);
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
    seed::data_repair(&portable_root, &locale_state, &mut logs);
    let (adopted_started_at, suspended, adoption_notice) = seed::adoption(
        &portable_root,
        &boot_vm,
        installed_engine_id.as_deref(),
        qemu_alive,
    );
    if let Some(notice) = adoption_notice {
        logs.push(notice);
    }
    let seed_dns_endpoint = seed::dns_endpoint(vm_config.as_ref());
    let (form, autoinstall_state) =
        seed::form_state(&portable_root, &boot_vm, &settings, vm_config.as_ref());
    // With no VM on disk the wizard is naming the one it is about to make:
    // the untouched name follows the version it starts on (`macos-tahoe`
    // for the seeded `tahoe`), and the Configure step keeps it in step with
    // later version edits. An existing VM keeps its own name.
    let vm_name = if has_existing_vms {
        boot_vm.clone()
    } else {
        crate::macos_version::default_vm_name(&form.macos_version)
    };
    let mut studio = Studio {
        portable_root,
        sentinel,
        ticks: 0,
        booted_at: std::time::Instant::now(),
        channel: settings.channel,
        stage: if setup_done || has_existing_vms {
            Stage::Dashboard
        } else {
            Stage::Setup(SetupStep::Welcome)
        },
        has_existing_vms,
        engines,
        selected_engine,
        catalog_state,
        pending_action: None,
        last_action: None,
        installed_engine_id,
        status,
        toasts: Store::default(),
        logs,
        logs_ui: crate::state::LogUiState::new(
            prefs
                .log_height_px
                .map_or(crate::ui::LOG_HEIGHT_DEFAULT, crate::ui::clamp_log_height),
        ),
        vm_config,
        form,
        vm: VmRuntimeState {
            name: vm_name,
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
        vms: VmManagerUiState::default(),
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
            extended_l2: false,
            compress: false,
        },
        suspend: SuspendUiState {
            info: suspended,
            busy: false,
            progress: Arc::new(AtomicU64::new(0)),
            supported: suspend_supported,
        },
        autoinstall: autoinstall_state,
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
            vms: std::collections::HashMap::new(),
            session_generation: 0,
            session: BridgeSession::default(),
            token: bridge_token,
            install_secret: None,
            served_port: None,
            served_bootstrap_host: None,
            served_token: None,
            guest_tools_handle: None,
            stop: None,
            healthy: false,
            health_pending: false,
            health_failures: 0,
            clipboard_local: String::new(),
            clipboard_remote: String::new(),
            clipboard_capture_pending: false,
            clipboard_guest_pending: false,
            clipboard_guest_since: 0,
            clipboard_probe_sequence: 0,
            clipboard_policy_handle: None,
            dns_policy_handle: None,
            dns_endpoint_draft: seed_dns_endpoint,
            dns_test_pending: false,
            clipboard_stats: None,
            clipboard_stats_pending: false,
            clipboard_sequence: 0,
            clipboard_posted_fingerprint: String::new(),
            clipboard_applied_id: 0,
            clipboard_text_retry: None,
            clipboard_pending_text: None,
            clipboard_capture_generation: 0,
            clipboard_probe_generation: 0,
            clipboard_probe_pending: false,
            clipboard_guest_write_pending: false,
            clipboard_expected_host_text: None,
            clipboard_guest_typed_retry: None,
            clipboard_guest_failures: 0,
            clipboard_guest_retry_tick: 0,
            clipboard_host_failures: 0,
            clipboard_host_retry_tick: 0,
            clipboard_capture_failures: 0,
            clipboard_forbidden_skip: None,
            clipboard_host_policy_seen: reims_core::prelude::ClipboardPolicy::default(),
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
            frontmost_write_method: reims_guest_bridge::ClipboardMethod::Copy,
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
            // The previous completed run's finding ids, persisted in
            // `ui_settings.toml`: the first toast of this session can
            // already tell new warnings from known ones.
            previous_finding_ids: prefs.doctor_finding_ids.clone(),
            ran_at: None,
            busy: false,
            fixes: Vec::new(),
            fix_busy: false,
            fix_all_pending: false,
            whpx_pending_reboot: false,
            // Filled by the launch Doctor run (see `run_doctor`).
            network_adapters: Vec::new(),
            capture_available: false,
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
            channel: prefs.update_channel,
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
            hide: prefs.tray_hide,
            hidden: false,
            autostart_app: prefs.autostart_app,
            autostart_vm: prefs.autostart_vm,
            menu_signature: String::new(),
            available: false,
            init_retry_ticks: 0,
            tray_watcher_absent_logged: false,
        },
        pipe: PipeUiState { op_inflight: 0 },
        fullscreen_hotkey: FullscreenHotkeyState {
            enabled: prefs.fullscreen_hotkey_enabled,
            chord_draft: prefs.fullscreen_hotkey.clone(),
            saved_chord: prefs.fullscreen_hotkey.clone(),
            invalid: false,
            service: None,
            failure_reported_for: None,
            service_failed_reported: false,
        },
        data_migrate: DataMigrateUiState {
            dest_text: String::new(),
            running: false,
            copied: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            delete_old: false,
            delete_old_confirm: false,
            report: None,
            done_dst: None,
            error: None,
        },
        host_integration: HostIntegrationUiState::default(),
        github_star: crate::state::GithubStarUiState::new(
            prefs.github_starred,
            prefs.star_popup_dismissed_unix,
        ),
        stream: crate::stream_session::StreamUiState::default(),
        apps: crate::state::AppsUiState::default(),
        launch_app: crate::launch_app::LaunchAppState::default(),
        shortcuts: crate::state::ShortcutsUiState::default(),
    };
    // A newer subscribed build already in the boot cache is offered on
    // the first frame; the background refresh re-evaluates when it lands.
    crate::evaluate_engine_update(&mut studio);
    (studio, Task::none())
}
