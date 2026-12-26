//! Application startup: CLI/GUI entry points, settings bootstrap and boot state construction.

use std::path::Path;

use crate::Message;
use crate::Stage;
use crate::Studio;
use crate::cli;
use crate::cli_cmd;
use crate::console;
use crate::fsutil;
use crate::fsutil::portable_root;
use crate::pipe_server;
use crate::ui;
use crate::ui::theme::Notice;
use crate::update;
use iced::Size;
use reims_core::prelude::HostOs;
use reims_core::prelude::Settings as StudioSettings;
use shadcn_iced::prelude::ApplicationExt;

mod seed;
mod state;
mod tasks;

#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "bench-api"))]
pub(crate) use state::boot_from;
#[cfg(test)]
use state::boot_from_with_probe;
pub(crate) use tasks::needs_fast_tick;
#[cfg(test)]
pub(crate) use tasks::{animation_frames_needed, tick_interval};

use state::boot_with_flags;
use tasks::subscription;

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
    /// `--serve-bridge <vm> --port <port>`: internal detached daemon for
    /// CLI-started VMs (see [`crate::bridge::service`]).
    ServeBridge { vm_name: String, port: u16 },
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
                "--cli"
                    | "--check"
                    | "--e2e"
                    | "--mcp"
                    | "--help"
                    | "-h"
                    | "--tap-create"
                    | "--serve-bridge"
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
        Some("--serve-bridge") => match args.get(1..) {
            Some([vm_name, flag, value]) if flag == "--port" && !vm_name.starts_with('-') => {
                value.parse::<u16>().map_or_else(
                    |_| {
                        Err(String::from(
                            "Usage: reims-studio --serve-bridge <vm> --port <port>",
                        ))
                    },
                    |port| {
                        Ok(BootArgs::ServeBridge {
                            vm_name: vm_name.clone(),
                            port,
                        })
                    },
                )
            }
            Some([vm_name, inline]) if !vm_name.starts_with('-') => inline
                .strip_prefix("--port=")
                .and_then(|port| port.parse::<u16>().ok())
                .map_or_else(
                    || {
                        Err(String::from(
                            "Usage: reims-studio --serve-bridge <vm> --port <port>",
                        ))
                    },
                    |port| {
                        Ok(BootArgs::ServeBridge {
                            vm_name: vm_name.clone(),
                            port,
                        })
                    },
                ),
            _ => Err(String::from(
                "Usage: reims-studio --serve-bridge <vm> --port <port>",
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
        Ok(BootArgs::ServeBridge { vm_name, port }) => std::process::exit(
            crate::bridge::service::run_service(&portable_root(), &vm_name, port),
        ),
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
        #[expect(
            clippy::disallowed_methods,
            reason = "the backend override must be in the process environment before iced spawns its threads"
        )]
        unsafe {
            std::env::set_var("ICED_BACKEND", "vello-cpu");
        }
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
    const ICON_PNG: &[u8] = include_bytes!("../../assets/reims-studio.png");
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
        match crate::settings::load_settings(root) {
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
