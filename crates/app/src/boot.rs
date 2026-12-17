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
use crate::adopted_vm_started_at_with;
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
    AutoinstallUiState, BridgeUiState, DataMigrateUiState, DiskImportUiState, DoctorUiState,
    EngineInstallState, EngineUpdateState, EngineUpdateUiState, FullscreenHotkeyState, GpuUiState,
    InstallerUiState, LocaleState, MetricsState, PreviewState, SnapshotUiState, SuspendUiState,
    ThemeState, TrayState, UpdateUiState, VmFormState, VmManagerUiState, VmRuntimeState,
};
use crate::suspend;
use crate::tray;
use crate::ui;
use crate::ui::theme::Notice;
use crate::ui::toast::Store;
use crate::update;
use crate::vm_inventory;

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

/// GUI-only launch flags (`--background`, `--start-vm`): combinable
/// with each other, exclusive with every headless mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct GuiFlags {
    /// Open hidden in the tray instead of showing the window
    /// (`--background`).
    pub(crate) start_hidden: bool,
    /// Start (or resume) the VM once after opening (`--start-vm`).
    pub(crate) start_vm_once: bool,
}

/// The parsed boot command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BootArgs {
    /// Open the GUI with `flags`.
    Gui(GuiFlags),
    /// `--check`: the headless engine visibility check.
    Check,
    /// `--e2e`: the check plus the archive SHA256.
    E2e,
    /// `--cli <command…>`: headless commands with their arguments.
    Cli(Vec<String>),
    /// `--mcp …`: MCP server over stdio, with its arguments (`--portable`).
    Mcp(Vec<String>),
    /// `--tap-create <inf>`: internal elevated helper for the
    /// TAP-Windows install fix (creates the adapter instance).
    TapCreate(std::path::PathBuf),
    /// `--help`/`-h`: print the usage and exit.
    Help,
}

/// Parses the arguments after the program name.
///
/// `--background` and `--start-vm` combine freely with each other but
/// with nothing else: mixing either into `--cli`/`--check`/`--e2e`/
/// `--mcp`/`--help` is a usage error, as is any unknown option. The
/// headless modes keep their historical shape (first word decides;
/// `--cli` and `--mcp` collect the rest verbatim).
pub(crate) fn parse_boot_args(args: &[String]) -> Result<BootArgs, String> {
    let gui_word = |word: &str| word == "--background" || word == "--start-vm";
    if args.iter().any(|arg| gui_word(arg)) {
        if let Some(other) = args.iter().find(|arg| {
            matches!(
                arg.as_str(),
                "--cli" | "--check" | "--e2e" | "--mcp" | "--help" | "-h" | "--tap-create"
            )
        }) {
            return Err(format!(
                "{other} cannot be combined with --background/--start-vm"
            ));
        }
        if let Some(other) = args.iter().find(|arg| !gui_word(arg)) {
            return Err(format!("Unknown option: {other}"));
        }
        return Ok(BootArgs::Gui(GuiFlags {
            start_hidden: args.iter().any(|arg| arg == "--background"),
            start_vm_once: args.iter().any(|arg| arg == "--start-vm"),
        }));
    }
    match args.first().map(String::as_str) {
        None => Ok(BootArgs::Gui(GuiFlags::default())),
        Some("--check") => Ok(BootArgs::Check),
        Some("--e2e") => Ok(BootArgs::E2e),
        Some("--cli") => Ok(BootArgs::Cli(args[1..].to_vec())),
        Some("--mcp") => Ok(BootArgs::Mcp(args[1..].to_vec())),
        Some("--tap-create") => match args.get(1..) {
            Some([inf]) => Ok(BootArgs::TapCreate(std::path::PathBuf::from(inf))),
            _ => Err(String::from(
                "Usage: reims-studio --tap-create <driver-inf-path>",
            )),
        },
        Some("--help" | "-h") => Ok(BootArgs::Help),
        Some(other) => Err(format!("Unknown option: {other}")),
    }
}

fn print_usage() {
    println!(
        "Usage: reims-studio [--background] [--start-vm] [--cli <command> | --mcp [--portable <dir>] | --check | --e2e | --help]"
    );
    println!("  --background  open the GUI hidden in the tray (a second --background");
    println!("           launch against a running instance exits silently, unfocused)");
    println!("  --start-vm    start (or resume) the VM once after opening; against a");
    println!("           running instance it neither focuses nor starts it");
    println!("           (use --cli vm start for that)");
    println!("  --cli    headless commands: version, doctor, diagnostics, runtime, vm,");
    println!("           installer, snapshot, compact, shot, qmp, key, type, click,");
    println!("           mouse, drag, focus, update (--cli help)");
    println!("  --mcp    serve an MCP server over stdio (JSON-RPC tools for the VM;");
    println!("           accepts only --portable <dir>)");
    println!("  --check  verify that a built engine is visible to the launcher");
    println!("  --e2e    also verify the engine archive SHA256");
}

/// Starts the launcher with the command line it was given.
///
/// `--check` and `--e2e` run the headless engine checks; `--mcp` serves
/// the MCP server over stdio; `--help` prints the usage; no arguments
/// open the GUI. `--background`/`--start-vm` are GUI-only flags (see
/// `parse_boot_args`). The Windows binary is a thin wrapper around this
/// entry point.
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_boot_args(&args) {
        Ok(BootArgs::Check) => {
            console::attach_for_cli();
            headless("--check", cli::Mode::Check)
        }
        Ok(BootArgs::E2e) => {
            console::attach_for_cli();
            headless("--e2e", cli::Mode::Install)
        }
        Ok(BootArgs::Cli(rest)) => {
            console::attach_for_cli();
            std::process::exit(cli_cmd::run_cli(&rest));
        }
        Ok(BootArgs::Mcp(rest)) => {
            console::attach_for_cli();
            std::process::exit(crate::mcp::run(&rest));
        }
        Ok(BootArgs::TapCreate(inf)) => {
            console::attach_for_cli();
            match reims_platform::create_tap_adapter(&inf) {
                Ok(()) => {
                    println!("TAP-Windows adapter ready");
                    std::process::exit(0);
                }
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        Ok(BootArgs::Help) => {
            console::attach_for_cli();
            print_usage();
            Ok(())
        }
        Err(error) => {
            console::attach_for_cli();
            eprintln!("{error}");
            eprintln!(
                "Usage: reims-studio [--background] [--start-vm] [--cli <command> | --mcp [--portable <dir>] | --check | --e2e | --help]"
            );
            std::process::exit(2);
        }
        Ok(BootArgs::Gui(flags)) => {
            // Single-instance handoff. A plain second launch asks the
            // running instance to come forward. A `--background` (or
            // `--start-vm`) launch against a live instance pings it
            // instead: when one answers, exit silently — no focus steal
            // for `--background`, and `--start-vm` neither focuses nor
            // starts anything in a running instance (the `--cli vm`
            // commands are the way to drive a live instance).
            if flags.start_hidden || flags.start_vm_once {
                if pipe_server::try_ping_existing(&portable_root()) {
                    return Ok(());
                }
            } else if pipe_server::try_focus_existing(&portable_root()) {
                return Ok(());
            }
            launch_gui(flags)
        }
    }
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

pub(crate) fn launch_gui(flags: GuiFlags) -> iced::Result {
    // Linux: winit panics during GUI initialisation when
    // `libxkbcommon-x11.so.0` is missing (clean Xubuntu-class installs),
    // before any window — and therefore before the in-GUI Doctor that
    // names the package — can exist. Refuse here with the package hint
    // instead of dying silently in a desktop launcher; `--cli doctor`
    // runs the full probe set headlessly.
    #[cfg(target_os = "linux")]
    if !crate::host_facts::xkbcommon_x11_present() {
        eprintln!(
            "reims-studio: libxkbcommon-x11.so.0 not found; install libxkbcommon-x11-0 \
             (Debian/Ubuntu) so the GUI can open, or run `reims-studio --cli doctor` \
             for all host checks."
        );
        std::process::exit(2);
    }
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
    iced::application(move || boot_with_flags(flags), update, ui::view)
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
        // exiting here, so `Message::WindowCloseRequested` can hide to
        // the tray when the preference is on (minimizing to the
        // taskbar where true hide is unavailable, and exiting for real
        // when it is off).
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

/// The one VM-start message an autostart launch owes, if any:
/// `ResumeVm` for a suspended VM, `StartVm` otherwise, routed through
/// the existing handlers exactly once (no retry). A launch still in
/// the setup wizard, an already-launched VM, a pending action, or any
/// pending confirmation modal suppresses it — a hidden window must
/// never be backed by a modal the user cannot see; when the existing
/// start handler itself gates on the installer-boot confirmation, that
/// modal simply appears when the window is next shown.
pub(crate) fn autostart_vm_message(studio: &Studio, want: bool) -> Option<Message> {
    if !want
        || studio.stage != Stage::Dashboard
        || studio.vm.launched
        || studio.pending_action.is_some()
        || studio.form.modal.is_some()
        || studio.vm.vm_confirm.is_some()
        || studio.snapshots.confirm.is_some()
        || studio.snapshots.start_confirm_installer
    {
        return None;
    }
    Some(if studio.suspend.info.is_some() {
        Message::ResumeVm
    } else {
        Message::StartVm
    })
}

pub(crate) fn boot_with_flags(flags: GuiFlags) -> (Studio, Task<Message>) {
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
    let tray_tooltip = tray::tray_tooltip(&studio, tray_vm_status);
    let tray_status = tray::init_tray_status(&tray_model, tray_vm_status, &tray_tooltip);
    studio.tray.available = tray_status.available();
    if studio.tray.available {
        studio.tray.menu_signature = tray::tray_render_signature(&tray_model, tray_vm_status);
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
        match std::env::current_exe() {
            Ok(exe) => {
                let workdir = studio.portable_root.clone();
                tray::autostart_apply_task(true, exe, workdir)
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
            autostart_vm_task,
            autostart_heal_task,
        ]),
    )
}

/// Whether `root` already holds at least one VM registration
/// (`vms/<name>/vm.toml` present). An existing setup must never be
/// trapped in the first-run wizard just because the
/// `setup_done.flag` file is missing (deleted, or the VMs were
/// created outside the wizard): boot goes straight to the dashboard
/// and the wizard offers the same door explicitly.
fn has_existing_vm(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root.join("vms")) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.path().join("vm.toml").is_file())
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
fn boot_from_with_probe(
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
        catalog::installed_engine_id(&portable_root, &boot_vm, settings.channel, &engines);
    let status = settings_notice.unwrap_or(status);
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
    // A sealed suspend pair survives launcher restarts. An unreadable record
    // still counts as present so it can be discarded explicitly instead of
    // being silently ignored by a fresh start.
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&portable_root, &boot_vm);
    // Boot auto-repair of stored absolute paths, before adoption reads
    // any registration: a portable folder moved by hand (or copied
    // without the migration) still names its old prefix in the
    // generated `reims-ctl` registrations and suspend records. The
    // repair is idempotent and rewrites only paths whose file exists
    // under this root; a failure is logged and never blocks the
    // start. The incomplete-migration marker means this folder was
    // itself a migration destination that never committed — worth a
    // log line (Doctor carries the finding); the folder stays in use
    // as the data folder either way.
    match crate::datamigrate::repair_paths_at(&portable_root) {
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
    if portable_root
        .join(crate::datamigrate::MARKER_FILE)
        .is_file()
    {
        logs.push(locale_state.tr("act-boot-migration-incomplete-log"));
    }
    // A QEMU that outlived the launcher (closed mid-run, crash) is adopted:
    // the pidfile plus the OS process creation time restore the running
    // state and the real uptime instead of claiming the VM is stopped.
    let adopted_started_at = adopted_vm_started_at_with(&ctl_dir, qemu_alive);
    let suspended = if adopted_started_at.is_some() {
        None
    } else {
        suspend::read_suspend_info(&ctl_dir).or_else(|| {
            suspend::has_suspend_state(&ctl_dir).then(|| suspend::SuspendInfo {
                schema_version: 0,
                vm_name: boot_vm.clone(),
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
        seed_drop_to_guest,
        seed_ime_bridge,
        seed_clipboard,
        seed_ram,
        seed_vcpus,
        seed_resolution,
        seed_auto_guest_setup,
        seed_audio,
        seed_graphics,
        seed_disk_bus,
        seed_disk_extended_l2,
        seed_disk_cache,
        seed_verbose,
        seed_mac,
        seed_target_display,
    ) = vm_config.as_ref().map_or(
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
                config.ime_bridge,
                reims_core::contracts::effective_clipboard_policy(config),
                config.ram_mib.to_string(),
                config.vcpus.to_string(),
                format!("{}x{}", config.resolution.width, config.resolution.height),
                config.auto_guest_setup,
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
    let seed_autoinstall = vm_config
        .as_ref()
        .and_then(|config| config.autoinstall.clone());
    // The network-mode form seeds from the saved intent (NAT when no
    // VM exists yet), so the dashboard card opens on the saved mode.
    let seed_network = vm_config.as_ref().map_or_else(
        reims_core::contracts::NetworkConfig::nat,
        reims_core::contracts::effective_network_config,
    );
    // The dashboard DNS editor's endpoint draft seeds from the saved
    // config (the Cloudflare default when there is none).
    let seed_dns_endpoint = vm_config.as_ref().map_or_else(
        || String::from(reims_core::contracts::DEFAULT_DOH_ENDPOINT),
        |config| reims_core::contracts::effective_dns_config(config).endpoint,
    );
    let mut autoinstall_state = AutoinstallUiState::new(boot_vm.clone());
    if let Some(checkpoint) = crate::autoinstall::runner::Checkpoint::load(
        &crate::autoinstall::checkpoint_path(&portable_root.join("vms").join(&boot_vm)),
    ) {
        autoinstall_state.apply_view(
            boot_vm.clone(),
            crate::autoinstall::StatusView::from_checkpoint(&checkpoint),
        );
    }
    // Clipboard limit drafts are the seeded policy's byte caps shown in
    // whole MiB (the card's input unit; the contract range is bytes).
    let mib = |bytes: u64| (bytes / (1024 * 1024)).to_string();
    let seed_limit_text_mib = mib(seed_clipboard.limits.max_text_bytes);
    let seed_limit_image_mib = mib(seed_clipboard.limits.max_image_bytes);
    let seed_limit_files_mib = mib(seed_clipboard.limits.max_files_bytes);
    let mut studio = Studio {
        portable_root,
        sentinel,
        ticks: 0,
        booted_at: std::time::Instant::now(),
        channel: settings.channel,
        bridge_token,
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
        vm_name: boot_vm.clone(),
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
            // Seeded from the saved network intent below (the blank
            // NAT default when no VM exists yet).
            network_mode: seed_network.mode,
            network_uplink_guid: seed_network.uplink_guid,
            network_uplink_name: seed_network.uplink_name,
            auto_guest_setup: seed_auto_guest_setup,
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
            raw_disk_passthrough: false,
            raw_disk_path_draft: String::new(),
            raw_disk_candidates: Vec::new(),
            raw_disks_probing: false,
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
            dns_policy_handle: None,
            dns_endpoint_draft: seed_dns_endpoint,
            dns_test_pending: false,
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
            frontmost_write_method: reims_guest_bridge::ClipboardMethod::Copy,
            host_drop_pending: false,
            host_drop_queue: std::collections::VecDeque::new(),
            host_drop_staging: false,
            host_drop_counter: 0,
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
        github_star: crate::state::GithubStarUiState::new(
            prefs.github_starred,
            prefs.star_popup_dismissed_unix,
        ),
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
        || studio.data_migrate.running
        || studio.autoinstall.busy
        || studio.autoinstall.is_running()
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
    // the handler hides/minimizes to the tray or exits for real.
    let closes = iced::window::close_requests().map(Message::WindowCloseRequested);
    // Tray interactions arrive event-driven instead of waiting for the
    // relaxed idle tick, so clicking Open brings the window back at once.
    let tray_events =
        iced::Subscription::run(crate::tray::tray_event_stream).map(Message::TrayEvent);
    let mut subscriptions = vec![tick, window_events, closes, tray_events];
    // ~60 fps: the toast's canvas spinner follows these full redraws, so the
    // stream only exists while a toast actually animates — or while the
    // update card's progress ring is downloading, or while the GitHub-star
    // popup is entering/exiting.
    if animation_frames_needed(&studio.toasts)
        || studio.update.state.is_downloading()
        || studio.github_star.needs_animation()
    {
        subscriptions
            .push(iced::time::every(constants::ANIMATION_TICK).map(|_| Message::AnimationTick));
    }
    Subscription::batch(subscriptions)
}

#[cfg(test)]
mod tests {
    use super::{BootArgs, GuiFlags, autostart_vm_message, parse_boot_args};
    use crate::test_support::{suspended_info, test_studio};
    use crate::{Message, Stage};

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    /// Creates a VM folder boot can discover (`vms/<name>/vm.toml`).
    fn write_vm_folder(root: &std::path::Path, name: &str) {
        let dir = root.join("vms").join(name);
        std::fs::create_dir_all(&dir).expect("vm dir");
        std::fs::write(dir.join("vm.toml"), format!("name = \"{name}\"\n")).expect("vm.toml");
    }

    #[test]
    fn parses_gui_flags_alone_and_combined() {
        assert_eq!(parse_boot_args(&[]), Ok(BootArgs::Gui(GuiFlags::default())));
        assert_eq!(
            parse_boot_args(&words(&["--background"])),
            Ok(BootArgs::Gui(GuiFlags {
                start_hidden: true,
                start_vm_once: false
            }))
        );
        assert_eq!(
            parse_boot_args(&words(&["--start-vm"])),
            Ok(BootArgs::Gui(GuiFlags {
                start_hidden: false,
                start_vm_once: true
            }))
        );
        assert_eq!(
            parse_boot_args(&words(&["--background", "--start-vm"])),
            Ok(BootArgs::Gui(GuiFlags {
                start_hidden: true,
                start_vm_once: true
            }))
        );
        assert_eq!(
            parse_boot_args(&words(&["--start-vm", "--background"])),
            Ok(BootArgs::Gui(GuiFlags {
                start_hidden: true,
                start_vm_once: true
            }))
        );
    }

    #[test]
    fn gui_flags_reject_exclusive_modes_and_unknown_words() {
        for args in [
            words(&["--background", "--cli", "vm", "start"]),
            words(&["--cli", "vm", "start", "--background"]),
            words(&["--background", "--check"]),
            words(&["--start-vm", "--e2e"]),
            words(&["--background", "--help"]),
            words(&["--background", "--bogus"]),
            words(&["--bogus"]),
        ] {
            assert!(
                parse_boot_args(&args).is_err(),
                "{args:?} must be a usage error"
            );
        }
    }

    #[test]
    fn mcp_mode_collects_its_rest_and_conflicts_with_gui_flags() {
        assert_eq!(
            parse_boot_args(&words(&["--mcp"])),
            Ok(BootArgs::Mcp(Vec::new()))
        );
        assert_eq!(
            parse_boot_args(&words(&["--mcp", "--portable=/tmp/x"])),
            Ok(BootArgs::Mcp(words(&["--portable=/tmp/x"])))
        );
        for args in [
            words(&["--background", "--mcp"]),
            words(&["--mcp", "--start-vm"]),
            words(&["--start-vm", "--mcp", "--portable=/tmp/x"]),
        ] {
            assert!(
                parse_boot_args(&args).is_err(),
                "{args:?} must be a usage error"
            );
        }
    }

    #[test]
    fn tap_create_mode_takes_exactly_one_inf_argument() {
        assert_eq!(
            parse_boot_args(&words(&["--tap-create", "C:/drv/oemvista.inf"])),
            Ok(BootArgs::TapCreate(std::path::PathBuf::from(
                "C:/drv/oemvista.inf"
            )))
        );
        for args in [
            words(&["--tap-create"]),
            words(&["--tap-create", "a.inf", "b.inf"]),
            words(&["--background", "--tap-create", "a.inf"]),
        ] {
            assert!(
                parse_boot_args(&args).is_err(),
                "{args:?} must be a usage error"
            );
        }
    }

    #[test]
    fn headless_modes_keep_their_historical_shape() {
        assert_eq!(parse_boot_args(&words(&["--check"])), Ok(BootArgs::Check));
        assert_eq!(parse_boot_args(&words(&["--e2e"])), Ok(BootArgs::E2e));
        assert_eq!(
            parse_boot_args(&words(&["--cli", "vm", "start"])),
            Ok(BootArgs::Cli(words(&["vm", "start"])))
        );
        assert_eq!(parse_boot_args(&words(&["--help"])), Ok(BootArgs::Help));
        assert_eq!(parse_boot_args(&words(&["-h"])), Ok(BootArgs::Help));
    }

    #[test]
    fn boot_repairs_stale_data_paths_before_adoption() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("newdata");
        let old_root = directory.path().join("olddata");
        let disk = root.join("vms/vm1/disk.qcow2");
        std::fs::create_dir_all(disk.parent().expect("parent")).expect("vm dir");
        std::fs::write(&disk, b"disk").expect("disk");
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(&root, "vm1");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        let old = old_root.display().to_string().replace('\\', "/");
        let registration = ctl_dir.join("vm.toml");
        std::fs::write(
            &registration,
            format!("disk = '{old}/vms/vm1/disk.qcow2'\n"),
        )
        .expect("ctl vm.toml");
        // An incomplete-migration marker in the root must not block
        // the boot or be removed by it.
        std::fs::write(
            root.join(crate::datamigrate::MARKER_FILE),
            b"migration in progress\n",
        )
        .expect("marker");

        let settings =
            reims_core::prelude::Settings::for_host(reims_core::prelude::HostOs::current());
        let _studio = super::boot_from(root.clone(), settings, None).0;

        let text = std::fs::read_to_string(&registration).expect("repaired ctl");
        let new = root.display().to_string().replace('\\', "/");
        assert!(text.contains(&new), "boot repaired the prefix: {text}");
        assert!(
            crate::datamigrate::stale_paths_at(&root).is_empty(),
            "no stale paths remain after boot repair"
        );
        assert!(
            root.join(crate::datamigrate::MARKER_FILE).is_file(),
            "the marker is left in place"
        );
    }

    #[test]
    fn boot_skips_setup_when_vms_exist_without_flag() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let vm_toml = root.join("vms/demo/vm.toml");
        std::fs::create_dir_all(vm_toml.parent().expect("parent")).expect("vm dir");
        std::fs::write(&vm_toml, b"name = \"demo\"\n").expect("vm.toml");
        assert!(!root.join("setup_done.flag").exists());
        let studio = crate::test_support::boot_with_root(root);
        assert!(studio.has_existing_vms);
        assert_eq!(
            studio.stage,
            Stage::Dashboard,
            "an existing setup must not be trapped in first-run"
        );
    }

    #[test]
    fn boot_binds_the_running_vm_instead_of_the_default() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        for name in ["stopped-vm", "running-vm"] {
            write_vm_folder(root, name);
        }
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "running-vm");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        let own_pid = std::process::id();
        std::fs::write(ctl_dir.join("qemu.pid"), own_pid.to_string()).expect("pidfile");

        // The real probe also matches the process name; the injected one
        // treats this live test process as the running QEMU.
        let settings =
            reims_core::prelude::Settings::for_host(reims_core::prelude::HostOs::current());
        let (studio, _task) =
            super::boot_from_with_probe(root.to_path_buf(), settings, None, &|pid| pid == own_pid);

        assert_eq!(studio.vm_name, "running-vm", "a running VM wins at boot");
        assert!(
            studio.vm.launched,
            "the running VM is adopted at boot, so its bridge can start"
        );
    }

    #[test]
    fn boot_keeps_the_remembered_vm_when_nothing_runs() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_vm_folder(root, "macos-tahoe");
        write_vm_folder(root, "macos-27");
        crate::ui::save_ui_prefs(
            root,
            &crate::ui::UiPrefs {
                active_vm: Some(String::from("macos-27")),
                ..crate::ui::UiPrefs::default()
            },
        )
        .expect("save prefs");

        let studio = crate::test_support::boot_with_root(root);
        assert_eq!(studio.vm_name, "macos-27");
        assert!(!studio.vm.launched, "nothing is running");
    }

    #[test]
    fn boot_ignores_an_unsafe_remembered_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // The remembered name is joined into the portable root at boot, so
        // an escaping value from a hand-edited prefs file is dropped.
        crate::ui::save_ui_prefs(
            root,
            &crate::ui::UiPrefs {
                active_vm: Some(String::from("../escape")),
                ..crate::ui::UiPrefs::default()
            },
        )
        .expect("save prefs");

        let studio = crate::test_support::boot_with_root(root);
        assert_eq!(studio.vm_name, reims_engine_mgr::DEFAULT_VM);
    }

    #[test]
    fn autostart_vm_message_gates() {
        let (_directory, mut studio) = test_studio();
        // Setup stage: no autostart.
        assert!(autostart_vm_message(&studio, true).is_none());
        studio.stage = Stage::Dashboard;
        assert!(matches!(
            autostart_vm_message(&studio, true),
            Some(Message::StartVm)
        ));
        assert!(autostart_vm_message(&studio, false).is_none(), "not wanted");

        studio.suspend.info = Some(suspended_info(&studio));
        assert!(matches!(
            autostart_vm_message(&studio, true),
            Some(Message::ResumeVm)
        ));
        studio.suspend.info = None;

        studio.vm.launched = true;
        assert!(
            autostart_vm_message(&studio, true).is_none(),
            "already launched"
        );
        studio.vm.launched = false;

        studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Launch));
        assert!(
            autostart_vm_message(&studio, true).is_none(),
            "pending action"
        );
        studio.pending_action = None;

        studio.snapshots.start_confirm_installer = true;
        assert!(
            autostart_vm_message(&studio, true).is_none(),
            "pending installer confirm"
        );
    }
}
